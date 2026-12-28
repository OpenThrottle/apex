use tokio::io::{AsyncBufReadExt as _, BufReader, DuplexStream, ReadHalf, WriteHalf};

use super::*;
use crate::device::{DeviceState, HostDeviceId};
use crate::input::Button;

const SMALL: FrameSize = FrameSize {
    width: 300,
    height: 600,
};

struct NoProcess;

impl Started for NoProcess {
    fn exited(&mut self) -> Option<String> {
        Some("adb: device offline\n".to_owned())
    }

    fn stop(&mut self) {}
}

/// The other end of a [`Screen`]: a device that does nothing by itself.
struct FakeSource {
    lines: tokio::io::Lines<BufReader<ReadHalf<DuplexStream>>>,
    out: WriteHalf<DuplexStream>,
}

impl FakeSource {
    async fn say(&mut self, kind: u8, parts: &[&[u8]]) {
        let message = wire::message(kind, parts);
        self.out.write_all(&message).await.expect("is read");
    }

    /// Send a frame whose picture is `name`.
    async fn frame(&mut self, name: &str) {
        let side = 1_u32.to_be_bytes();
        self.say(wire::FRAME, &[&side, &side, name.as_bytes()])
            .await;
    }

    /// The next command, without its number.
    async fn command(&mut self) -> (String, String) {
        let line = tokio::time::timeout(Duration::from_secs(5), self.lines.next_line())
            .await
            .expect("a command")
            .expect("reads")
            .expect("is connected");
        let (number, command) = line.split_once(' ').expect("has a number");
        (number.to_owned(), command.to_owned())
    }

    /// Answer the next command, and return it.
    async fn answer(&mut self, error: &str) -> String {
        let (number, command) = self.command().await;
        self.say(wire::ANSWER, &[format!("{number}{error}").as_bytes()])
            .await;
        command
    }
}

async fn open(kind: DeviceKind) -> (Arc<Screen>, FakeSource) {
    let (ours, theirs) = tokio::io::duplex(64 * 1024);
    let (output, input) = tokio::io::split(ours);
    let (lines, out) = tokio::io::split(theirs);
    let mut source = FakeSource {
        lines: BufReader::new(lines).lines(),
        out,
    };
    source.say(wire::READY, &[wire::VERSION.as_bytes()]).await;
    let device = HostDevice {
        id: HostDeviceId::Adb("X".to_owned()),
        machine: None,
        offline: false,
        name: "Pixel".to_owned(),
        kind,
        os_version: None,
        state: DeviceState::Booted,
        foldable: None,
        serial: None,
        problem: None,
    };
    let connection = Connection {
        input: Box::new(input),
        output: Box::new(output),
        process: Box::new(NoProcess),
    };
    let screen = Screen::start(&device, connection).await.expect("starts");
    (screen, source)
}

async fn next(viewer: &mut Viewer) -> Option<String> {
    let frame = tokio::time::timeout(Duration::from_secs(5), viewer.frame())
        .await
        .expect("a frame in time")?;
    let picture = BASE64.decode(&*frame.data).expect("base64");
    Some(String::from_utf8(picture).expect("text"))
}

#[tokio::test]
async fn frames_come_only_while_someone_watches() {
    let (screen, mut source) = open(DeviceKind::AndroidPhysical).await;
    let mut first = screen.watch(SMALL).expect("watches");
    // The first command there is: nothing was asked for before.
    assert_eq!(source.command().await.1, "show 300 600 60");
    source.frame("one").await;
    assert_eq!(next(&mut first).await.as_deref(), Some("one"));

    // A screen that does not change sends nothing, so the second viewer gets what the first has.
    let mut second = screen
        .watch(FrameSize {
            width: 200,
            height: 900,
        })
        .expect("watches");
    assert_eq!(next(&mut second).await.as_deref(), Some("one"));
    assert_eq!(source.command().await.1, "show 300 900 60", "fits both");

    second.resize(SMALL);
    assert_eq!(source.command().await.1, "show 300 600 60");
    drop(first);
    drop(second);
    assert_eq!(source.command().await.1, "hide");

    // One that was under way is not kept for the next viewer.
    source.frame("late").await;
    let mut third = screen.watch(SMALL).expect("watches");
    assert_eq!(source.command().await.1, "show 300 600 60");
    source.frame("new").await;
    let got = next(&mut third).await;
    assert!(
        matches!(got.as_deref(), Some("new" | "late")),
        "never the frame from before: {got:?}"
    );
}

#[tokio::test]
async fn a_slow_viewer_skips_to_the_newest_frame() {
    let (screen, mut source) = open(DeviceKind::IosSimulator).await;
    let mut slow = screen.watch(SMALL).expect("watches");
    let mut fast = screen.watch(SMALL).expect("watches");
    for n in 1..=20 {
        source.frame(&n.to_string()).await;
        assert_eq!(next(&mut fast).await, Some(n.to_string()), "in order");
    }
    assert_eq!(next(&mut slow).await.as_deref(), Some("20"));
    source.frame("21").await;
    assert_eq!(next(&mut slow).await.as_deref(), Some("21"));
}

#[tokio::test]
async fn input_waits_for_the_device_and_passes_its_refusal_on() {
    let (screen, mut source) = open(DeviceKind::AndroidPhysical).await;
    let (sent, commands) = tokio::join!(screen.send(&Input::Tap { x: 0.5, y: 0.25 }), async {
        [source.answer("").await, source.answer("").await]
    });
    assert_eq!(sent, Ok(()));
    assert_eq!(
        commands,
        ["touch down 0.50000 0.25000", "touch up 0.50000 0.25000"]
    );

    let back = Input::Button(Button::Back);
    let (sent, command) = tokio::join!(
        screen.send(&back),
        source.answer(" SecurityException: no permission")
    );
    assert_eq!(command, "key 4 0");
    assert_eq!(
        sent.expect_err("refused").to_string(),
        "Pixel did not take the input: SecurityException: no permission"
    );
}

#[tokio::test]
async fn a_button_the_device_lacks_is_never_sent() {
    let (screen, mut source) = open(DeviceKind::IosSimulator).await;
    let refused = screen.send(&Input::Button(Button::Back)).await;
    assert_eq!(
        refused,
        Err(Error::NoButton("Back", DeviceKind::IosSimulator))
    );
    let (_, command) = tokio::join!(screen.send(&Input::Button(Button::Home)), source.answer(""));
    assert_eq!(command, "button home");
}

#[tokio::test]
async fn a_device_that_goes_away_ends_the_stream_and_the_input_with_the_reason() {
    let (screen, mut source) = open(DeviceKind::AndroidPhysical).await;
    let mut viewer = screen.watch(SMALL).expect("watches");
    let text = Input::Text("hello".to_owned());
    let (sent, ()) = tokio::join!(screen.send(&text), async {
        source.command().await;
        source.command().await;
        drop(source);
    });
    let gone = Error::Screen("Pixel".to_owned(), "adb: device offline".to_owned());
    assert_eq!(sent, Err(gone.clone()));
    assert_eq!(next(&mut viewer).await, None);
    assert!(screen.is_closed());
    assert_eq!(screen.watch(SMALL).map(|_| ()), Err(gone));
}

#[tokio::test]
async fn dropping_the_screen_ends_the_connection() {
    let (screen, mut source) = open(DeviceKind::AndroidPhysical).await;
    let viewer = screen.watch(SMALL).expect("watches");
    drop(screen);
    assert_eq!(source.command().await.1, "show 300 600 60", "still held");
    drop(viewer);
    while let Ok(Some(_)) = source.lines.next_line().await {}
}
