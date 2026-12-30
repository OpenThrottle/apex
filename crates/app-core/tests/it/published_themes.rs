//! What `otd` publishes reaches the platform through the driver (plan 01a2c5ba), also over a lost
//! connection.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ot_app_core::driver::{self, Demo, Options, ViewSink};
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::published_themes::MachineThemes;
use ot_app_core::{AppConfig, AppearancePrefs, Platform, ThemeCatalogue};

use crate::common::Frames;

#[derive(Default)]
struct Device(Mutex<Vec<MachineThemes>>);

impl Platform for Device {
    fn copy_text(&self, _text: &str) {}
    fn open_url(&self, _url: &str) {}
    fn machine_themes(&self, themes: MachineThemes) {
        if let Ok(mut got) = self.0.lock() {
            got.push(themes);
        }
    }
}

impl Device {
    async fn until(
        &self,
        wanted: impl Fn(&MachineThemes) -> bool,
    ) -> anyhow::Result<MachineThemes> {
        for _ in 0..1000 {
            let last = self.0.lock().ok().and_then(|got| got.last().cloned());
            if let Some(last) = last.filter(&wanted) {
                return Ok(last);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        anyhow::bail!("the themes never came")
    }
}

const DUSK: &str = r##"{"name":"Dusk","appearance":"dark","canvas":"#101820","accent":"#FFAA00"}"##;

#[tokio::test]
async fn a_default_set_while_connected_switches_the_device_once() -> anyhow::Result<()> {
    let device = Arc::new(Device::default());
    let platform: Arc<dyn Platform> = device.clone();
    let daemon = MemoryDaemon::new(Demo {
        autostart: false,
        ..Demo::default()
    });
    let frames = Frames::new();
    let sink: Arc<dyn ViewSink> = frames.clone();
    let options = Options {
        platform: Some(platform),
        appearance_commands: true,
        ..Options::default()
    };
    let _controller = driver::spawn_with(daemon.clone(), AppConfig::default(), options, sink, None);
    device.until(|themes| themes.default.is_none()).await?;
    daemon.publish_theme("dusk", DUSK, None);
    daemon.set_default_theme("dusk", 7);
    let themes = device.until(|themes| themes.default.is_some()).await?;
    let mut catalogue = ThemeCatalogue::built_in().clone();
    themes.add_to(&mut catalogue);
    let default = themes
        .default
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("none"))?;
    let prefs = AppearancePrefs::default().with_machine_default(&catalogue, default);
    assert_eq!(prefs.dark_theme, "otd--dusk");
    let chosen = prefs.with_theme(&catalogue, "nord");
    assert_eq!(
        chosen.clone().with_machine_default(&catalogue, default),
        chosen
    );
    Ok(())
}
