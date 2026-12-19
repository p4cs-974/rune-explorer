//! The Blood Tools setting: turning them on installs them, "Update Blood Tools" updates them, and
//! at most once a day opening a search asks the tap whether there are newer builds, which the
//! search bar then offers. All of it happens on a background thread, and none of it while the
//! setting is off (ADR 0001).

use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rune::Tx;

use crate::app::State;
use crate::blood_tools::{self, Builds};

const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// When the tap was last asked, and what it offered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    /// Seconds since 1970.
    pub at: u64,
    pub offered: Builds,
}

enum News {
    /// The tools are installed now, or why they aren't.
    Installed(Result<(), String>),
    /// An update ended: whether it changed anything.
    Updated(Result<bool, String>),
    /// `asked`: the tap was asked just now. `newer`: it offers builds that aren't installed.
    Checked { asked: Option<Check>, newer: bool },
}

pub struct Blood {
    /// An install or update is running.
    busy: bool,
    /// The tap offers newer builds than those installed.
    pub newer: bool,
    news: (Sender<News>, Receiver<News>),
}

impl Default for Blood {
    fn default() -> Blood {
        Blood {
            busy: false,
            newer: false,
            news: mpsc::channel(),
        }
    }
}

fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.unwrap_or_default().as_secs()
}

fn installed() -> Option<Builds> {
    blood_tools::installed(&blood_tools::folder()).map(|(_, builds)| builds)
}

impl State {
    fn in_background(&self, work: impl FnOnce() -> Option<News> + Send + 'static) {
        let (news, wake) = (self.blood.news.0.clone(), self.wakers.all());
        std::thread::spawn(move || {
            if let Some(found) = work() {
                let _ = news.send(found);
                wake();
            }
        });
    }

    /// Searches with the Blood Tools from now on, installing them if needed, or no longer.
    pub fn toggle_blood(&mut self, tx: &mut Tx) {
        self.prefs.blood = !self.prefs.blood;
        self.save_settings();
        self.blood.newer = false;
        if !self.prefs.blood {
            self.win.notice = Some("Search no longer uses the Blood Tools.".to_string());
            return self.search_again(tx);
        }
        self.win.notice = Some("Getting the Blood Tools ready…".to_string());
        self.in_background(|| {
            let ready = match installed() {
                Some(_) => Ok(()),
                None => blood_tools::update(&blood_tools::folder()).map(|_| ()),
            };
            Some(News::Installed(ready))
        });
    }

    /// Has every Pane's search use the setting as it is now.
    fn search_again(&mut self, tx: &mut Tx) {
        let on = self.prefs.blood;
        for pane in self.panes_mut() {
            pane.set_blood(on, tx);
        }
    }

    pub fn update_blood(&mut self) {
        if !self.prefs.blood || self.blood.busy {
            return;
        }
        self.blood.busy = true;
        self.win.notice = Some("Updating the Blood Tools…".to_string());
        self.in_background(|| {
            let before = installed();
            let after = blood_tools::update(&blood_tools::folder());
            Some(News::Updated(after.map(|after| before != Some(after))))
        });
    }

    /// Finds out whether the tap offers newer builds, asking it at most once a day.
    pub fn check_blood(&mut self) {
        if !self.prefs.blood || self.blood.busy {
            return;
        }
        let last = self.blood_check();
        self.in_background(move || {
            let have = installed()?;
            let fresh = last.filter(|c| now().abs_diff(c.at) < CHECK_EVERY.as_secs());
            let (offered, asked) = match fresh {
                Some(check) => (check.offered, None),
                None => {
                    // No network is no news: the next search asks again.
                    let offered = blood_tools::latest().ok()?;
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
            let notice = match news {
                News::Checked { asked, newer } => {
                    self.blood.newer = newer && self.prefs.blood;
                    if let Some(check) = asked {
                        self.save_blood_check(&check);
                    }
                    continue;
                }
                News::Installed(_) if !self.prefs.blood => continue,
                News::Installed(Ok(())) => {
                    self.search_again(tx);
                    "Search uses the Blood Tools.".to_string()
                }
                News::Installed(Err(why)) => {
                    self.search_again(tx);
                    format!("Couldn’t install the Blood Tools, so search stays built in. {why}")
                }
                News::Updated(result) => {
                    self.blood.busy = false;
                    self.blood.newer &= result.is_err();
                    match result {
                        Ok(true) => "Updated the Blood Tools.".to_string(),
                        Ok(false) => "The Blood Tools are up to date.".to_string(),
                        Err(why) => format!("Couldn’t update the Blood Tools. {why}"),
                    }
                }
            };
            self.home_of_mut(None).notice = Some(notice);
        }
        changed
    }
}
