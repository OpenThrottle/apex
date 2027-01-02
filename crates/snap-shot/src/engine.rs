//! The engine over a [`Screen`]: which window, in what order, and for how long.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use ot_app_core::snap_shot::{
    Capture, CaptureFailure, CaptureRequest, SnapShotEngine, SnapShotPermission,
    SnapShotPermissionStatus, SnapShotShortcut, SnapShotSink, SnapShotSupport,
};

use ot_permissions::{Permissions, Status};

use crate::Chords;
use crate::feedback::Feedback;
use crate::text::WindowText;
use crate::watch::{Keyboard, Watcher};
use crate::window::{Wanted, Window, choose};

/// How long one picture may take. ScreenCaptureKit needs a fraction of a second, or about one the
/// first time.
const LIMIT: Duration = Duration::from_secs(5);

/// How long a capture waits for the window's text, counted from its start.
const TEXT_LIMIT: Duration = Duration::from_secs(3);
/// How long before that the reading ends, so that what it has by then arrives in time.
const TEXT_MARGIN: Duration = Duration::from_millis(200);

const CLOSED: &str = "The window closed before it could be captured. Try again.";
const TIMED_OUT: &str = "macOS took too long to capture the window. Try again.";
const STOPPED: &str = "The capture stopped before it finished. Try again.";

/// The system's screen.
pub(crate) trait Screen: Send + Sync + 'static {
    /// The picture as the system hands it over, for the animation.
    type Image: Send + 'static;

    /// Whether this process can record the screen. Never prompts. It may be behind what the user
    /// has allowed since the app started, which [`Permissions`] tells.
    fn permitted(&self) -> bool;
    /// The process of the app in front.
    fn front_app(&self) -> Option<i32>;
    /// The windows on screen, front to back.
    fn windows(&self) -> Vec<Window>;
    /// Take the picture of the window `id` alone, as a PNG file, and send it to `done`. Returns at
    /// once.
    fn picture(&self, id: u32, done: Sender<Picture<Self::Image>>);
    /// Whether this process can read other apps' windows, as [`Self::permitted`].
    fn text_permitted(&self) -> bool;
    /// The text of `window`, as much as can be read by `deadline`; `None` when it cannot be. Blocks.
    fn text(&self, window: &Window, deadline: Instant) -> Option<WindowText>;
}

pub(crate) type Picture<I> = Result<Shot<I>, PictureError>;

/// A picture taken: as a PNG file, and as it came.
pub(crate) struct Shot<I> {
    pub(crate) png: Vec<u8>,
    pub(crate) image: I,
}

/// Why there is no picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PictureError {
    NotPermitted,
    /// The window is gone.
    Closed,
    /// Anything else, in the system's words.
    #[cfg_attr(
        not(target_os = "macos"),
        expect(dead_code, reason = "only the macOS screen gives it")
    )]
    Failed(String),
}

impl From<PictureError> for CaptureFailure {
    fn from(error: PictureError) -> Self {
        match error {
            PictureError::NotPermitted => Self::NotPermitted,
            PictureError::Closed => Self::Other(CLOSED.to_owned()),
            PictureError::Failed(why) => {
                Self::Other(format!("macOS could not capture the window: {why}"))
            }
        }
    }
}

/// A capture asked for: the window as it was then, or why there is none.
struct Job {
    target: Result<Window, CaptureFailure>,
    request: CaptureRequest,
    sink: SnapShotSink,
}

/// Something to do about a permission.
struct Errand {
    permission: SnapShotPermission,
    act: Act,
    sink: SnapShotSink,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Act {
    Check,
    Ask,
    /// Clear the entry, then ask. Screen Recording only.
    Reset,
}

pub(crate) struct Engine<S> {
    screen: Arc<S>,
    /// To the thread that sees to the permissions one after another, so that the newest answer
    /// comes last. Reading one waits for a new process, which no caller should.
    errands: Sender<Errand>,
    /// To the thread that takes one picture after another, which ends with the engine.
    jobs: Sender<Job>,
    watcher: Watcher,
}

impl<S: Screen> Engine<S> {
    pub(crate) fn new(
        screen: S,
        permissions: Arc<dyn Permissions>,
        keyboard: impl Keyboard,
        chords: Option<Arc<dyn Chords>>,
        feedback: impl Feedback<S::Image>,
    ) -> Self {
        let watcher = Watcher::new(keyboard, chords);
        Self::with_limits(screen, permissions, watcher, feedback, LIMIT, TEXT_LIMIT)
    }

    fn with_limits(
        screen: S,
        permissions: Arc<dyn Permissions>,
        watcher: Watcher,
        feedback: impl Feedback<S::Image>,
        limit: Duration,
        text_limit: Duration,
    ) -> Self {
        let screen = Arc::new(screen);
        let (errands, queue) = mpsc::channel::<Errand>();
        let (here, allowed) = (Arc::clone(&screen), Arc::clone(&permissions));
        // Without the thread nothing is reported, and the status stays as it was.
        drop(
            thread::Builder::new()
                .name("snap-shot-permissions".to_owned())
                .spawn(move || {
                    for errand in queue {
                        run_errand(&*here, &*allowed, errand);
                    }
                }),
        );
        let (jobs, queue) = mpsc::channel::<Job>();
        let worker = Arc::clone(&screen);
        // Without the thread the queue is closed, which `capture` reports.
        drop(
            thread::Builder::new()
                .name("snap-shot".to_owned())
                .spawn(move || {
                    for job in queue {
                        let Job {
                            target,
                            request,
                            sink,
                        } = job;
                        let taken = target.and_then(|window| {
                            take(&worker, window, request, &feedback, limit, text_limit)
                        });
                        match taken {
                            Ok(capture) => sink.captured(capture),
                            // Allowed since the app started: said apart, as the cure is another.
                            Err(CaptureFailure::NotPermitted)
                                if permissions.screen_recording() == Status::Granted =>
                            {
                                sink.failed(CaptureFailure::NeedsReopen);
                            }
                            Err(failure) => sink.failed(failure),
                        }
                    }
                }),
        );
        Self {
            screen,
            errands,
            jobs,
            watcher,
        }
    }

    fn send_errand(&self, permission: SnapShotPermission, act: Act, sink: SnapShotSink) {
        // Fails only without the thread.
        let _ = self.errands.send(Errand {
            permission,
            act,
            sink,
        });
    }

    /// The window to capture, as things are now.
    fn target(&self, behind_app: bool) -> Result<Window, CaptureFailure> {
        // First: without it the list has no titles, and a picture would be refused anyway.
        if !self.screen.permitted() {
            return Err(CaptureFailure::NotPermitted);
        }
        let wanted = if behind_app {
            i32::try_from(std::process::id()).ok().map(Wanted::Behind)
        } else {
            self.screen.front_app().map(Wanted::Of)
        };
        wanted
            .and_then(|wanted| choose(&self.screen.windows(), wanted).cloned())
            .ok_or(CaptureFailure::NoWindow)
    }
}

fn run_errand<S: Screen>(screen: &S, permissions: &dyn Permissions, errand: Errand) {
    let Errand {
        permission,
        act,
        sink,
    } = errand;
    let mut status = standing(screen, permissions, permission);
    match (act, permission) {
        (Act::Reset, SnapShotPermission::ScreenRecording) => {
            if let Err(error) = permissions.reset_and_ask_screen_recording() {
                sink.reset_failed(format!("Screen Recording was not reset: {error}."));
            }
            status = standing(screen, permissions, permission);
        }
        // Allowed already: nothing to ask.
        (Act::Ask, _) if status == SnapShotPermissionStatus::NotGranted => {
            match permission {
                SnapShotPermission::ScreenRecording => permissions.ask_screen_recording(),
                SnapShotPermission::Accessibility => permissions.ask_accessibility(),
            }
            status = standing(screen, permissions, permission);
        }
        _ => {}
    }
    sink.permission(permission, status);
}

/// The page of System Settings › Privacy & Security that lists the apps with `permission`.
const fn settings_url(permission: SnapShotPermission) -> &'static str {
    match permission {
        SnapShotPermission::ScreenRecording => {
            "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
        }
        SnapShotPermission::Accessibility => {
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
        }
    }
}

/// Where `permission` stands: what the system allows now, and whether this process has it.
fn standing<S: Screen>(
    screen: &S,
    permissions: &dyn Permissions,
    permission: SnapShotPermission,
) -> SnapShotPermissionStatus {
    let (allowed, here) = match permission {
        SnapShotPermission::ScreenRecording => (permissions.screen_recording(), screen.permitted()),
        SnapShotPermission::Accessibility => (permissions.accessibility(), screen.text_permitted()),
    };
    match allowed {
        Status::NotGranted => SnapShotPermissionStatus::NotGranted,
        Status::Granted if !here => SnapShotPermissionStatus::NeedsReopen,
        Status::Granted | Status::NotApplicable => SnapShotPermissionStatus::Granted,
    }
}

/// Capture `window`, with the text and the feedback `request` asks for.
fn take<S: Screen>(
    screen: &Arc<S>,
    window: Window,
    request: CaptureRequest,
    feedback: &impl Feedback<S::Image>,
    limit: Duration,
    text_limit: Duration,
) -> Result<Capture, CaptureFailure> {
    let started = Instant::now();
    let (done, picture) = mpsc::channel();
    screen.picture(window.id, done);
    // Beside the picture, which does not wait for it.
    let text = request
        .include_text
        .then(|| read(screen, &window, started, text_limit));
    // One that comes after the limit finds nobody listening, and is dropped.
    let Shot { png, image } = picture.recv_timeout(limit).map_err(|error| {
        CaptureFailure::Other(
            match error {
                RecvTimeoutError::Timeout => TIMED_OUT,
                RecvTimeoutError::Disconnected => STOPPED,
            }
            .to_owned(),
        )
    })??;
    // Now that the frame is taken, and before the text, which may be a while.
    if request.sound {
        feedback.sound();
    }
    if request.flash {
        feedback.flash(&window);
    }
    // None in time, or none at all: the picture goes without it.
    let text = text
        .and_then(|text| {
            text.recv_timeout(text_limit.saturating_sub(started.elapsed()))
                .ok()
        })
        .flatten()
        .filter(|text| !text.text.is_empty());
    // Last, as OpenThrottle comes forward. It waits for nothing, so neither does the chip.
    if request.animation {
        feedback.fly(&window, image);
    }
    Ok(Capture {
        png,
        app_name: window.app_name,
        window_title: window.title,
        text_cut: text.as_ref().is_some_and(|text| text.cut),
        text: text.map(|text| text.text),
    })
}

/// Read the text of `window` on a thread of its own, which a hung app cannot keep the next capture
/// waiting with.
fn read<S: Screen>(
    screen: &Arc<S>,
    window: &Window,
    started: Instant,
    limit: Duration,
) -> Receiver<Option<WindowText>> {
    let (done, text) = mpsc::channel();
    // Not this app's own window: the system answers for those on the calling thread, and AppKit's
    // views may only be asked on the main one.
    if i64::from(window.pid) == i64::from(std::process::id()) {
        return text;
    }
    let screen = Arc::clone(screen);
    let window = window.clone();
    let deadline = started + limit.saturating_sub(TEXT_MARGIN);
    // Without the thread the channel is closed, which is no text.
    drop(
        thread::Builder::new()
            .name("snap-shot-text".to_owned())
            .spawn(move || {
                // Nobody listens once the time is up.
                let _ = done.send(screen.text(&window, deadline));
            }),
    );
    text
}

impl<S: Screen> SnapShotEngine for Engine<S> {
    fn support(&self) -> SnapShotSupport {
        SnapShotSupport {
            app_text: true,
            modifier_pairs: true,
        }
    }

    fn watch(&self, shortcut: &SnapShotShortcut, sink: SnapShotSink) {
        self.watcher.watch(shortcut.clone(), sink);
    }

    fn pause_watching(&self) {
        self.watcher.pause();
    }

    fn stop_watching(&self) {
        self.watcher.stop();
    }

    fn capture(&self, request: CaptureRequest, sink: SnapShotSink) {
        // Here and not on the thread: OpenThrottle may be in front by the time that gets to it.
        let target = self.target(request.behind_app);
        // Failures queue too, so captures are reported in the order they were asked for.
        let job = Job {
            target,
            request,
            sink,
        };
        if let Err(mpsc::SendError(job)) = self.jobs.send(job) {
            job.sink.failed(CaptureFailure::Other(STOPPED.to_owned()));
        }
    }

    fn check_permission(&self, permission: SnapShotPermission, sink: SnapShotSink) {
        self.send_errand(permission, Act::Check, sink);
    }

    fn ask_permission(&self, permission: SnapShotPermission, sink: SnapShotSink) {
        self.send_errand(permission, Act::Ask, sink);
    }

    fn reset_screen_recording(&self, sink: SnapShotSink) {
        self.send_errand(SnapShotPermission::ScreenRecording, Act::Reset, sink);
    }

    fn open_settings(&self, permission: SnapShotPermission) {
        let pane = settings_url(permission);
        // A thread, only to wait for `open` to end. Nothing opening is plain to see.
        drop(
            thread::Builder::new()
                .name("snap-shot-settings".to_owned())
                .spawn(move || {
                    drop(
                        std::process::Command::new("/usr/bin/open")
                            .arg(pane)
                            .status(),
                    );
                }),
        );
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use ot_app_core::app;
    use ot_app_core::snap_shot::Event;
    use ot_permissions::{FakePermissions, NoPermissions, PermissionError};
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    use super::*;
    use crate::watch::tests::FakeKeyboard;
    use crate::window::tests::window;

    type Pixels = Result<Vec<u8>, PictureError>;

    /// The picture as the fake hands it over: its bytes again.
    fn shot(pixels: Pixels) -> Picture<Vec<u8>> {
        pixels.map(|png| Shot {
            image: png.clone(),
            png,
        })
    }

    /// Notes what it is told, with the window.
    #[derive(Clone, Default)]
    struct FakeFeedback(Arc<Mutex<Vec<String>>>);

    impl Feedback<Vec<u8>> for FakeFeedback {
        fn sound(&self) {
            self.0.lock().unwrap().push("sound".to_owned());
        }
        fn flash(&self, window: &Window) {
            self.0.lock().unwrap().push(format!("flash {}", window.id));
        }
        fn fly(&self, window: &Window, image: Vec<u8>) {
            let mut told = self.0.lock().unwrap();
            told.push(format!("fly {} {image:?}", window.id));
        }
    }

    /// How the fake answers for one window.
    #[derive(Clone)]
    enum Answer {
        Now(Pixels),
        After(Duration, Pixels),
        Never,
        /// Lets go of the sender without a word.
        Dropped,
    }

    #[derive(Default)]
    struct State {
        refused: bool,
        /// Taken away by the user, while this process still thinks it may.
        removed: bool,
        front: Option<i32>,
        windows: Vec<Window>,
        answers: Vec<(u32, Answer)>,
        /// The windows a picture was asked of.
        pictures: Vec<u32>,
        /// The text, and every accessibility call made.
        text: Option<(Duration, WindowText)>,
        text_refused: bool,
        text_calls: usize,
        kept: Vec<Sender<Picture<Vec<u8>>>>,
    }

    #[derive(Clone, Default)]
    struct FakeScreen(Arc<Mutex<State>>);

    impl Screen for FakeScreen {
        type Image = Vec<u8>;

        fn permitted(&self) -> bool {
            !self.0.lock().unwrap().refused
        }
        fn front_app(&self) -> Option<i32> {
            self.0.lock().unwrap().front
        }
        fn windows(&self) -> Vec<Window> {
            self.0.lock().unwrap().windows.clone()
        }
        fn picture(&self, id: u32, done: Sender<Picture<Vec<u8>>>) {
            let mut state = self.0.lock().unwrap();
            state.pictures.push(id);
            let answer = state.answers.iter().find(|(of, _)| *of == id);
            match answer.map(|(_, answer)| answer.clone()) {
                Some(Answer::Now(picture)) => done.send(shot(picture)).unwrap(),
                Some(Answer::After(wait, picture)) => {
                    thread::spawn(move || {
                        thread::sleep(wait);
                        let _ = done.send(shot(picture));
                    });
                }
                Some(Answer::Never) => state.kept.push(done),
                Some(Answer::Dropped) | None => {}
            }
        }
        fn text_permitted(&self) -> bool {
            let mut state = self.0.lock().unwrap();
            state.text_calls += 1;
            !state.text_refused
        }
        fn text(&self, _: &Window, _: Instant) -> Option<WindowText> {
            let answer = {
                let mut state = self.0.lock().unwrap();
                state.text_calls += 1;
                state.text.clone()
            };
            let (wait, text) = answer?;
            thread::sleep(wait);
            Some(text)
        }
    }

    const REQUEST: CaptureRequest = CaptureRequest {
        include_text: false,
        sound: false,
        flash: false,
        animation: false,
        behind_app: false,
    };

    fn screen(answers: Vec<(u32, Answer)>) -> FakeScreen {
        FakeScreen(Arc::new(Mutex::new(State {
            front: Some(10),
            windows: answers.iter().map(|(id, _)| window(*id, 10)).collect(),
            answers,
            ..State::default()
        })))
    }

    /// The system as `screen` has it.
    fn allowed(screen: &FakeScreen) -> FakePermissions {
        let state = screen.0.lock().unwrap();
        let status = if state.refused || state.removed {
            Status::NotGranted
        } else {
            Status::Granted
        };
        FakePermissions::new(status, status)
    }

    fn next(events: &mut UnboundedReceiver<app::Event>) -> Event {
        match events.blocking_recv() {
            Some(app::Event::SnapShot(event)) => event,
            _ => panic!("the engine did not report"),
        }
    }

    /// One capture with a short limit, and its report.
    fn capture(screen: &FakeScreen) -> Event {
        capture_as(screen, REQUEST)
    }

    fn capture_as(screen: &FakeScreen, request: CaptureRequest) -> Event {
        capture_with(screen, request, FakeFeedback::default())
    }

    fn capture_with(screen: &FakeScreen, request: CaptureRequest, feedback: FakeFeedback) -> Event {
        let (out, mut events) = unbounded_channel();
        let engine = Engine::with_limits(
            screen.clone(),
            Arc::new(allowed(screen)),
            Watcher::new(FakeKeyboard::default(), None),
            feedback,
            Duration::from_millis(50),
            Duration::from_millis(400),
        );
        engine.capture(request, SnapShotSink::new(out));
        next(&mut events)
    }

    fn failed(message: &str) -> Event {
        Event::Failed(CaptureFailure::Other(message.to_owned()))
    }

    #[test]
    fn a_capture_has_the_picture_and_the_windows_names() {
        let screen = screen(vec![(1, Answer::Now(Ok(vec![1, 2])))]);
        assert_eq!(
            capture(&screen),
            Event::Captured(Capture {
                png: vec![1, 2],
                app_name: "App 10".to_owned(),
                window_title: "Window 1".to_owned(),
                text: None,
                text_cut: false,
            })
        );
    }

    #[test]
    fn a_missing_permission_is_reported_and_no_picture_is_taken() {
        let screen = screen(vec![(1, Answer::Now(Ok(vec![1])))]);
        screen.0.lock().unwrap().refused = true;
        assert_eq!(
            capture(&screen),
            Event::Failed(CaptureFailure::NotPermitted)
        );
        assert!(screen.0.lock().unwrap().pictures.is_empty());
    }

    #[test]
    fn a_permission_refused_by_the_picture_is_reported_as_that() {
        let screen = screen(vec![(1, Answer::Now(Err(PictureError::NotPermitted)))]);
        screen.0.lock().unwrap().removed = true;
        assert_eq!(
            capture(&screen),
            Event::Failed(CaptureFailure::NotPermitted)
        );
    }

    #[test]
    fn no_window_and_no_app_in_front_are_reported() {
        let screen = screen(Vec::new());
        assert_eq!(capture(&screen), Event::Failed(CaptureFailure::NoWindow));
        screen.0.lock().unwrap().front = None;
        assert_eq!(capture(&screen), Event::Failed(CaptureFailure::NoWindow));
    }

    #[test]
    fn a_closed_a_slow_and_a_dropped_window_each_say_so() {
        let closed = Answer::Now(Err(PictureError::Closed));
        assert_eq!(capture(&screen(vec![(1, closed)])), failed(CLOSED));
        assert_eq!(
            capture(&screen(vec![(1, Answer::Never)])),
            failed(TIMED_OUT)
        );
        assert_eq!(
            capture(&screen(vec![(1, Answer::Dropped)])),
            failed(STOPPED)
        );
    }

    #[test]
    fn captures_are_reported_in_the_order_asked_for() {
        let slow = Answer::After(Duration::from_millis(50), Ok(vec![1]));
        let screen = screen(vec![(1, slow), (2, Answer::Now(Ok(vec![2])))]);
        let (out, mut events) = unbounded_channel();
        let engine = Engine::new(
            screen.clone(),
            Arc::new(allowed(&screen)),
            FakeKeyboard::default(),
            None,
            FakeFeedback::default(),
        );
        engine.capture(REQUEST, SnapShotSink::new(out.clone()));
        // Another window comes to the front at once: the first capture keeps its own.
        screen.0.lock().unwrap().windows.remove(0);
        engine.capture(REQUEST, SnapShotSink::new(out.clone()));
        screen.0.lock().unwrap().windows.clear();
        engine.capture(REQUEST, SnapShotSink::new(out));
        let pictures: Vec<_> = (0..2)
            .map(|_| match next(&mut events) {
                Event::Captured(capture) => capture.png,
                other => panic!("not captured: {other:?}"),
            })
            .collect();
        assert_eq!(pictures, [vec![1], vec![2]]);
        assert_eq!(next(&mut events), Event::Failed(CaptureFailure::NoWindow));
    }

    const SOUND: CaptureRequest = CaptureRequest {
        sound: true,
        ..REQUEST
    };
    const FLASH: CaptureRequest = CaptureRequest {
        flash: true,
        ..REQUEST
    };
    const ANIMATION: CaptureRequest = CaptureRequest {
        animation: true,
        ..REQUEST
    };
    const ALL: CaptureRequest = CaptureRequest {
        sound: true,
        flash: true,
        ..ANIMATION
    };

    /// What the feedback was told by one capture.
    fn told(screen: &FakeScreen, request: CaptureRequest) -> Vec<String> {
        let feedback = FakeFeedback::default();
        capture_with(screen, request, feedback.clone());
        let told = feedback.0.lock().unwrap();
        told.clone()
    }

    #[test]
    fn each_switch_plays_only_its_own_part() {
        let screen = screen(vec![(7, Answer::Now(Ok(vec![1])))]);
        assert_eq!(told(&screen, REQUEST), [""; 0]);
        assert_eq!(told(&screen, SOUND), ["sound"]);
        assert_eq!(told(&screen, FLASH), ["flash 7"]);
        assert_eq!(told(&screen, ANIMATION), ["fly 7 [1]"]);
        assert_eq!(told(&screen, ALL), ["sound", "flash 7", "fly 7 [1]"]);
    }

    #[test]
    fn a_failed_capture_plays_nothing() {
        for answer in [
            Answer::Now(Err(PictureError::Closed)),
            Answer::Never,
            Answer::Dropped,
        ] {
            assert_eq!(told(&screen(vec![(1, answer)]), ALL), [""; 0]);
        }
        assert_eq!(told(&screen(Vec::new()), ALL), [""; 0], "no window");
    }

    #[test]
    fn the_flash_waits_for_the_frame_and_not_for_the_text() {
        let screen = with_text(Duration::from_millis(300), "late");
        screen.0.lock().unwrap().answers[0].1 = Answer::Never;
        let feedback = FakeFeedback::default();
        let (out, mut events) = unbounded_channel();
        let engine = Engine::with_limits(
            screen.clone(),
            Arc::new(allowed(&screen)),
            Watcher::new(FakeKeyboard::default(), None),
            feedback.clone(),
            Duration::from_secs(20),
            Duration::from_secs(20),
        );
        let request = CaptureRequest {
            include_text: true,
            ..ALL
        };
        engine.capture(request, SnapShotSink::new(out));
        let frame = loop {
            if let Some(frame) = screen.0.lock().unwrap().kept.pop() {
                break frame;
            }
            thread::sleep(Duration::from_millis(1));
        };
        assert_eq!(*feedback.0.lock().unwrap(), [""; 0], "no frame yet");
        frame.send(shot(Ok(vec![1]))).unwrap();
        while feedback.0.lock().unwrap().len() < 2 {
            thread::sleep(Duration::from_millis(1));
        }
        assert!(events.try_recv().is_err(), "the text is still being read");
        assert!(matches!(next(&mut events), Event::Captured(_)));
        let told = feedback.0.lock().unwrap();
        assert_eq!(*told, ["sound", "flash 1", "fly 1 [1]"]);
    }

    const WITH_TEXT: CaptureRequest = CaptureRequest {
        include_text: true,
        ..REQUEST
    };

    /// A window whose picture comes at once, and its text after `wait`.
    fn with_text(wait: Duration, text: &str) -> FakeScreen {
        let screen = screen(vec![(1, Answer::Now(Ok(vec![1])))]);
        let text = WindowText {
            text: text.to_owned(),
            cut: true,
        };
        screen.0.lock().unwrap().text = Some((wait, text));
        screen
    }

    fn text_of(event: Event) -> (Option<String>, bool) {
        match event {
            Event::Captured(capture) => (capture.text, capture.text_cut),
            other => panic!("not captured: {other:?}"),
        }
    }

    #[test]
    fn a_capture_has_the_windows_text_when_asked_for() {
        // Later than the picture, and in time.
        let screen = with_text(Duration::from_millis(20), "button");
        let event = capture_as(&screen, WITH_TEXT);
        assert_eq!(text_of(event), (Some("button".to_owned()), true));
    }

    #[test]
    fn without_app_text_no_accessibility_call_is_made() {
        let screen = with_text(Duration::ZERO, "button");
        assert_eq!(text_of(capture(&screen)), (None, false));
        assert_eq!(screen.0.lock().unwrap().text_calls, 0);
    }

    #[test]
    fn an_app_that_does_not_answer_is_captured_in_time_without_text() {
        let screen = with_text(Duration::from_secs(20), "late");
        let started = Instant::now();
        assert_eq!(text_of(capture_as(&screen, WITH_TEXT)), (None, false));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_window_with_no_text_or_none_to_be_read_has_none() {
        let screen = with_text(Duration::ZERO, "");
        assert_eq!(text_of(capture_as(&screen, WITH_TEXT)), (None, false));
        screen.0.lock().unwrap().text = None;
        assert_eq!(text_of(capture_as(&screen, WITH_TEXT)), (None, false));
    }

    #[test]
    fn this_apps_own_window_is_captured_without_text() {
        let screen = with_text(Duration::ZERO, "button");
        {
            let mut state = screen.0.lock().unwrap();
            let own = i32::try_from(std::process::id()).unwrap();
            state.front = Some(own);
            state.windows[0].pid = own;
        }
        assert_eq!(text_of(capture_as(&screen, WITH_TEXT)), (None, false));
        assert_eq!(screen.0.lock().unwrap().text_calls, 0);
    }

    #[test]
    fn a_capture_refused_only_to_this_process_says_to_reopen() {
        let screen = screen(vec![(1, Answer::Now(Ok(vec![1])))]);
        screen.0.lock().unwrap().refused = true;
        let system = FakePermissions::new(Status::Granted, Status::Granted);
        let (out, mut events) = unbounded_channel();
        let engine = Engine::new(
            screen,
            Arc::new(system),
            FakeKeyboard::default(),
            None,
            FakeFeedback::default(),
        );
        engine.capture(REQUEST, SnapShotSink::new(out));
        assert_eq!(
            next(&mut events),
            Event::Failed(CaptureFailure::NeedsReopen)
        );
    }

    const SCREEN: SnapShotPermission = SnapShotPermission::ScreenRecording;
    const TEXT: SnapShotPermission = SnapShotPermission::Accessibility;

    /// An engine over `system`, and where `permission` stands after each call given it.
    fn stands(
        screen: &FakeScreen,
        system: impl Permissions + 'static,
        permission: SnapShotPermission,
        calls: &[fn(&Engine<FakeScreen>, SnapShotPermission, SnapShotSink)],
    ) -> Vec<SnapShotPermissionStatus> {
        let (out, mut events) = unbounded_channel();
        let engine = Engine::new(
            screen.clone(),
            Arc::new(system),
            FakeKeyboard::default(),
            None,
            FakeFeedback::default(),
        );
        calls
            .iter()
            .map(|call| {
                call(&engine, permission, SnapShotSink::new(out.clone()));
                match next(&mut events) {
                    Event::Permission {
                        permission: of,
                        status,
                    } if of == permission => status,
                    other => panic!("not where {permission:?} stands: {other:?}"),
                }
            })
            .collect()
    }

    #[test]
    fn each_permission_is_asked_for_alone_and_only_while_missing() {
        use SnapShotPermissionStatus::{Granted, NotGranted};
        for (permission, asked) in [
            (SCREEN, "ask screen recording"),
            (TEXT, "ask accessibility"),
        ] {
            let system = FakePermissions::new(Status::NotGranted, Status::Granted);
            let seen = stands(
                &screen(Vec::new()),
                system.clone(),
                permission,
                &[
                    Engine::check_permission,
                    Engine::ask_permission,
                    Engine::ask_permission,
                ],
            );
            assert_eq!(seen, [NotGranted, Granted, Granted]);
            assert_eq!(system.calls(), [asked], "once, and nothing is reset");
        }
    }

    #[test]
    fn a_change_in_system_settings_is_seen_by_the_next_check() {
        use SnapShotPermissionStatus::{Granted, NeedsReopen, NotGranted};
        for permission in [SCREEN, TEXT] {
            let system = FakePermissions::new(Status::NotGranted, Status::NotGranted);
            let screen = screen(Vec::new());
            let check = |system: &FakePermissions| {
                stands(
                    &screen,
                    system.clone(),
                    permission,
                    &[Engine::check_permission],
                )
            };
            {
                let mut state = screen.0.lock().unwrap();
                (state.refused, state.text_refused) = (true, true);
            }
            assert_eq!(check(&system), [NotGranted]);
            system.set(Status::Granted);
            assert_eq!(check(&system), [NeedsReopen], "not in this process yet");
            {
                let mut state = screen.0.lock().unwrap();
                (state.refused, state.text_refused) = (false, false);
            }
            assert_eq!(check(&system), [Granted]);
            // This process may go on saying yes.
            system.set(Status::NotGranted);
            assert_eq!(check(&system), [NotGranted]);
            assert_eq!(system.calls(), [""; 0]);
        }
    }

    #[test]
    fn a_reset_clears_and_asks_and_a_failed_one_says_so() {
        let reset: fn(&Engine<FakeScreen>, SnapShotPermission, SnapShotSink) =
            |engine, _, sink| engine.reset_screen_recording(sink);
        let system = FakePermissions::new(Status::NotGranted, Status::Granted);
        let seen = stands(&screen(Vec::new()), system.clone(), SCREEN, &[reset]);
        assert_eq!(seen, [SnapShotPermissionStatus::Granted]);
        assert_eq!(system.calls(), ["reset screen recording"]);

        let (out, mut events) = unbounded_channel();
        let engine = Engine::new(
            screen(Vec::new()),
            Arc::new(Unresettable),
            FakeKeyboard::default(),
            None,
            FakeFeedback::default(),
        );
        engine.reset_screen_recording(SnapShotSink::new(out));
        assert_eq!(
            next(&mut events),
            Event::ResetFailed("Screen Recording was not reset: no.".to_owned())
        );
        assert!(matches!(next(&mut events), Event::Permission { .. }));
    }

    #[derive(Debug)]
    struct Unresettable;

    impl Permissions for Unresettable {
        fn screen_recording(&self) -> Status {
            Status::NotGranted
        }
        fn reset_and_ask_screen_recording(&self) -> Result<Status, PermissionError> {
            Err(PermissionError("no".to_owned()))
        }
        fn ask_screen_recording(&self) {}
        fn accessibility(&self) -> Status {
            NoPermissions.accessibility()
        }
        fn ask_accessibility(&self) {}
    }
}
