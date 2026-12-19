//! The Blood Tools setting: turning it on installs them, the Settings page updates them, and at
//! most once a day opening a search or that page asks the tap whether there are newer builds. All
//! of it happens on a background thread, and none of it while the setting is off (ADR 0001).

use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rune::Tx;

use crate::app::State;
use crate::blood_tools::Builds;

const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// When the tap was last asked, and what it offered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    /// Seconds since 1970.
    pub at: u64,
    pub offered: Builds,
}

/// The tools in the app's folder and the tap they come from; tests put their own here.
#[derive(Clone, Copy)]
pub struct Source {
    pub installed: fn() -> Option<Builds>,
    pub version: fn() -> Option<String>,
    pub update: fn() -> Result<Builds, String>,
    pub latest: fn() -> Result<Builds, String>,
}

#[cfg(not(test))]
const SOURCE: Source = Source {
    installed: || crate::blood_tools::installed(&crate::blood_tools::folder()).map(|(_, builds)| builds),
    version: || crate::blood_tools::version(&crate::blood_tools::folder()),
    update: || crate::blood_tools::update(&crate::blood_tools::folder()),
    latest: crate::blood_tools::latest,
};

/// No test downloads anything by accident.
#[cfg(test)]
const SOURCE: Source = Source {
    installed: || None,
    version: || None,
    update: || Err("No network.".to_string()),
    latest: || Err("No network.".to_string()),
};

enum News {
    /// The version installed, read when the Settings page opened.
    Version(Option<String>),
    /// An install or update ended. `check`: the tap was asked, and this is what it has.
    Done {
        result: Result<Option<Check>, String>,
        version: Option<String>,
    },
    /// `asked`: the tap was asked just now. `newer`: it offers builds that aren't installed.
    Checked { asked: Option<Check>, newer: bool },
}

pub struct Blood {
    /// An install or update is running.
    pub busy: bool,
    /// Whether the tap offers newer builds than those installed, once that is known.
    pub newer: Option<bool>,
    /// What is installed, as the Settings page shows it, once that is known.
    pub version: Option<String>,
    /// Why the last install or update failed.
    pub problem: Option<String>,
    pub source: Source,
    news: (Sender<News>, Receiver<News>),
}

impl Default for Blood {
    fn default() -> Blood {
        Blood {
            busy: false,
            newer: None,
            version: None,
            problem: None,
            source: SOURCE,
            news: mpsc::channel(),
        }
    }
}

fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.unwrap_or_default().as_secs()
}

impl State {
    fn in_background(&self, work: impl FnOnce(Source) -> Option<News> + Send + 'static) {
        let (news, wake) = (self.blood.news.0.clone(), self.wakers.all());
        let source = self.blood.source;
        std::thread::spawn(move || {
            if let Some(found) = work(source) {
                let _ = news.send(found);
                wake();
            }
        });
    }

    /// Searches with the Blood Tools from now on, installing them if needed, or no longer.
    pub fn toggle_blood(&mut self, tx: &mut Tx) {
        self.prefs.blood = !self.prefs.blood;
        self.save_settings();
        self.blood.newer = None;
        self.blood.problem = None;
        if self.prefs.blood {
            self.get_blood(false);
        } else {
            self.search_again(tx);
        }
    }

    pub fn update_blood(&mut self) {
        self.get_blood(true);
    }

    /// Installs the tools, or with `update` also replaces them by what the tap has now.
    fn get_blood(&mut self, update: bool) {
        if !self.prefs.blood || self.blood.busy {
            return;
        }
        self.blood.busy = true;
        self.blood.problem = None;
        self.in_background(move |source| {
            let there = !update && (source.installed)().is_some();
            let result = if there {
                Ok(None)
            } else {
                (source.update)().map(|offered| Some(Check { at: now(), offered }))
            };
            Some(News::Done { result, version: (source.version)() })
        });
    }

    /// Has every Pane's search use the setting as it is now.
    fn search_again(&mut self, tx: &mut Tx) {
        let on = self.prefs.blood;
        for pane in self.panes_mut() {
            pane.set_blood(on, tx);
        }
    }

    /// Finds out what the Settings page shows about the tools.
    pub fn look_at_blood(&mut self) {
        if self.prefs.blood && !self.blood.busy {
            self.in_background(|source| Some(News::Version((source.version)())));
            self.check_blood();
        }
    }

    /// Finds out whether the tap offers newer builds, asking it at most once a day.
    pub fn check_blood(&mut self) {
        if !self.prefs.blood || self.blood.busy {
            return;
        }
        let last = self.blood_check();
        self.in_background(move |source| {
            let have = (source.installed)()?;
            let fresh = last.filter(|c| now().abs_diff(c.at) < CHECK_EVERY.as_secs());
            let (offered, asked) = match fresh {
                Some(check) => (check.offered, None),
                None => {
                    // No network is no news: the next search asks again.
                    let offered = (source.latest)().ok()?;
                    let check = Check { at: now(), offered: offered.clone() };
                    (offered, Some(check))
                }
            };
            Some(News::Checked { asked, newer: offered != have })
        });
    }

    /// Takes in what the background found out; true when anything visible changed.
    pub fn poll_blood(&mut self, tx: &mut Tx) -> bool {
        let mut changed = false;
        while let Ok(news) = self.blood.news.1.try_recv() {
            changed = true;
            match news {
                News::Version(version) if !self.blood.busy => self.blood.version = version,
                News::Checked { asked, newer } if !self.blood.busy => {
                    self.blood.newer = self.prefs.blood.then_some(newer);
                    if let Some(check) = asked {
                        self.save_blood_check(&check);
                    }
                }
                // What an install or update that began since comes to is newer.
                News::Version(_) | News::Checked { .. } => {}
                News::Done { result, version } => {
                    self.blood.busy = false;
                    self.blood.version = version;
                    match result {
                        Ok(Some(check)) => self.save_blood_check(&check),
                        Ok(None) => {}
                        Err(why) => self.blood.problem = self.prefs.blood.then_some(why),
                    }
                    if self.prefs.blood {
                        self.search_again(tx);
                        self.check_blood();
                    }
                }
            }
        }
        changed
    }
}
