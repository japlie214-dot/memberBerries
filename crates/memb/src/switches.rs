//! The owner's switches (T062 phase P4): what is off, by which layer, and the one sentence that
//! says so.
//!
//! Two layers, the owner's and the pocket's own. The owner's layer is the environment
//! (`MEMB_OFF`, `MEMB_POCKETS`, `MEMB_POCKET_OFF`; `MEMB_NO_MEMORY` keeps its older, narrower
//! meaning of silencing the Memory Pocket's capture side) and `config.toml` (`[pockets]`:
//! `enabled`, `off`, `read_only`, `allow_agent_create`, `allow_agent_delete`). The environment is
//! read and the config file is read again on every tool call, so a change by `memb pocket
//! disable` or `memb config set` reaches a running server on its next call. A pocket's own
//! `enabled` and `mode` (what `update_pocket` writes) are the second layer and can never undo
//! the owner's.
//!
//! Every refusal is a fixed sentence that names its layer. The Memory Pocket is never touched
//! by the pocket switches, and the owner's own commands (`memb pocket`, `memb form`, `memb
//! config`, `memb doctor`) are never blocked by them: they are how the owner turns things back on.

use crate::config::Config;
use crate::pockets::Gate;
use memb_core::handbook;
use std::path::Path;

/// Every tool answers this while `MEMB_OFF=1`.
pub const ALL_OFF: &str = "memb is switched off by the environment (MEMB_OFF=1)";
const POCKETS_OFF_ENV: &str = "custom pockets are switched off by the environment (MEMB_POCKETS=0)";
const POCKETS_OFF_CONFIG: &str =
    "custom pockets are switched off by the owner (config pockets.enabled)";
const POCKET_OFF_ENV: &str = "that pocket is switched off by the environment (MEMB_POCKET_OFF)";
const POCKET_OFF_CONFIG: &str = "that pocket is switched off by the owner (config pockets.off)";
const POCKET_READ_ONLY: &str = "that pocket is read-only by the owner (config pockets.read_only)";

/// The owner's layer as it is right now.
#[derive(Debug, Clone, PartialEq)]
pub struct Switches {
    all_off: bool,
    pockets_env_off: bool,
    pockets_off_ids_env: Vec<String>,
    pockets_enabled: bool,
    pockets_off_ids: Vec<String>,
    pockets_read_only_ids: Vec<String>,
    allow_create: bool,
    allow_delete: bool,
    /// `attention.enabled`: whether the Handbook holds the lesson of the watch over long chats.
    long_chat: bool,
}

fn env_is(name: &str, value: &str) -> bool {
    std::env::var(name).ok().as_deref() == Some(value)
}

/// `MEMB_OFF=1`: everything is off. Also the check the hook and the daemon make.
pub fn all_off() -> bool {
    env_is("MEMB_OFF", "1")
}

/// The ids in `MEMB_POCKET_OFF` (comma-separated); an entry that is not a pocket id is ignored.
fn env_ids() -> Vec<String> {
    std::env::var("MEMB_POCKET_OFF")
        .unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_owned())
        .filter(|s| memb_store::check_pocket_id(s).is_ok())
        .collect()
}

impl Switches {
    /// The environment now and the configuration given.
    pub fn from_config(cfg: &Config) -> Self {
        Switches {
            all_off: all_off(),
            pockets_env_off: env_is("MEMB_POCKETS", "0"),
            pockets_off_ids_env: env_ids(),
            pockets_enabled: cfg.pockets.enabled,
            pockets_off_ids: cfg.pockets.off.clone(),
            pockets_read_only_ids: cfg.pockets.read_only.clone(),
            allow_create: cfg.pockets.allow_agent_create,
            allow_delete: cfg.pockets.allow_agent_delete,
            long_chat: cfg.attention.enabled,
        }
    }

    pub fn long_chat(&self) -> bool {
        self.long_chat
    }

    /// The same, read again: the environment always, the config file when it can be read and is
    /// valid. A config that cannot be read keeps the values last read: a switch is never
    /// dropped because the file was being rewritten or was broken by hand.
    pub fn refresh(&self, root: &Path) -> Self {
        match Config::load(root) {
            Ok(cfg) => Self::from_config(&cfg),
            Err(_) => Switches {
                all_off: all_off(),
                pockets_env_off: env_is("MEMB_POCKETS", "0"),
                pockets_off_ids_env: env_ids(),
                ..self.clone()
            },
        }
    }

    /// What `MEMB_OFF=1` does.
    pub fn is_all_off(&self) -> bool {
        self.all_off
    }

    /// The sentence for "all custom pockets are off", if they are.
    pub fn pockets_off_reason(&self) -> Option<&'static str> {
        if self.pockets_env_off {
            Some(POCKETS_OFF_ENV)
        } else if !self.pockets_enabled {
            Some(POCKETS_OFF_CONFIG)
        } else {
            None
        }
    }

    /// The sentence for "this custom pocket is off by the owner" (the whole feature being off
    /// counts), if it is. The built-in pockets are never off here.
    pub fn pocket_off_reason(&self, id: &str) -> Option<&'static str> {
        if id == memb_store::MEMORY_POCKET || id == handbook::POCKET {
            return None;
        }
        if let Some(why) = self.pockets_off_reason() {
            return Some(why);
        }
        if self.pockets_off_ids_env.iter().any(|i| i == id) {
            return Some(POCKET_OFF_ENV);
        }
        if self.pockets_off_ids.iter().any(|i| i == id) {
            return Some(POCKET_OFF_CONFIG);
        }
        None
    }

    /// The sentence for "this custom pocket is read-only by the owner", if it is.
    pub fn pocket_read_only_reason(&self, id: &str) -> Option<&'static str> {
        (id != memb_store::MEMORY_POCKET && self.pockets_read_only_ids.iter().any(|i| i == id))
            .then_some(POCKET_READ_ONLY)
    }

    /// Whether a node tool may touch the pocket `id`: not when the owner switched it off, and a
    /// write not when the owner made it read-only. The Memory Pocket always passes.
    pub fn check_node_tool(&self, id: &str, write: bool) -> Result<(), &'static str> {
        if write && id == handbook::POCKET {
            return Err(handbook::FIXED);
        }
        if let Some(why) = self.pocket_off_reason(id) {
            return Err(why);
        }
        if write {
            if let Some(why) = self.pocket_read_only_reason(id) {
                return Err(why);
            }
        }
        Ok(())
    }

    /// The ids of the pockets whose nodes must not be read (off by the owner), among `ids`.
    pub fn switched_off_among(&self, ids: &[String]) -> Vec<String> {
        ids.iter()
            .filter(|id| self.pocket_off_reason(id).is_some())
            .cloned()
            .collect()
    }

    /// The owner's own view (`memb pocket`, `memb form`): the same switches are shown, the limits
    /// that apply to agents (`allow_agent_create`, `allow_agent_delete`) do not apply to the owner.
    pub fn owner(&self) -> Self {
        Switches {
            allow_create: true,
            allow_delete: true,
            ..self.clone()
        }
    }

    /// What agents may create and delete.
    pub fn gate(&self) -> Gate {
        Gate {
            allow_create: self.allow_create,
            allow_delete: self.allow_delete,
        }
    }

    /// The state of each switch, for `memb doctor`: (name, value, set by the environment).
    pub fn lines(&self) -> Vec<String> {
        let yn = |b: bool| if b { "on" } else { "off" };
        let ids = |v: &[String]| {
            if v.is_empty() {
                "none".to_owned()
            } else {
                v.join(", ")
            }
        };
        vec![
            format!(
                "MEMB_OFF: {}",
                if self.all_off {
                    "set, everything is off"
                } else {
                    "not set"
                }
            ),
            format!(
                "MEMB_NO_MEMORY: {}",
                if env_is("MEMB_NO_MEMORY", "1") {
                    "set, Memory Pocket capture and scroll access are off"
                } else {
                    "not set"
                }
            ),
            format!(
                "custom pockets: {} (MEMB_POCKETS {}, config pockets.enabled {})",
                yn(self.pockets_off_reason().is_none()),
                if self.pockets_env_off { "0" } else { "not 0" },
                self.pockets_enabled
            ),
            format!(
                "pockets off: environment {} / config {}",
                ids(&self.pockets_off_ids_env),
                ids(&self.pockets_off_ids)
            ),
            format!(
                "pockets read-only: config {}",
                ids(&self.pockets_read_only_ids)
            ),
            format!(
                "agents may create: {} / delete: {}",
                yn(self.allow_create),
                yn(self.allow_delete)
            ),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV: Mutex<()> = Mutex::new(());

    fn with_env<T>(vars: &[(&str, &str)], f: impl FnOnce() -> T) -> T {
        let _guard = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let names = [
            "MEMB_OFF",
            "MEMB_POCKETS",
            "MEMB_POCKET_OFF",
            "MEMB_NO_MEMORY",
        ];
        for n in names {
            std::env::remove_var(n);
        }
        for (k, v) in vars {
            std::env::set_var(k, v);
        }
        let out = f();
        for n in names {
            std::env::remove_var(n);
        }
        out
    }

    fn cfg(text: &str) -> Config {
        Config::parse(text).unwrap()
    }

    #[test]
    fn nothing_is_off_by_default_and_the_memory_pocket_never_is() {
        with_env(&[], || {
            let s = Switches::from_config(&Config::default());
            assert!(!s.is_all_off() && s.pockets_off_reason().is_none());
            assert_eq!(s.check_node_tool("lab", true), Ok(()));
            assert_eq!(s.check_node_tool("memory", true), Ok(()));
        });
        with_env(
            &[("MEMB_POCKETS", "0"), ("MEMB_POCKET_OFF", "memory,lab")],
            || {
                let s = Switches::from_config(&cfg(
                    "[pockets]\nenabled = false\noff = [\"lab\"]\nread_only = [\"lab\"]\n",
                ));
                assert_eq!(
                    s.check_node_tool("memory", true),
                    Ok(()),
                    "the Memory Pocket is not a custom pocket"
                );
            },
        );
    }

    #[test]
    fn each_switch_names_its_layer() {
        with_env(&[("MEMB_POCKETS", "0")], || {
            let s = Switches::from_config(&Config::default());
            assert_eq!(s.check_node_tool("lab", false), Err(POCKETS_OFF_ENV));
        });
        with_env(&[], || {
            let s = Switches::from_config(&cfg("[pockets]\nenabled = false\n"));
            assert_eq!(s.check_node_tool("lab", false), Err(POCKETS_OFF_CONFIG));
        });
        with_env(&[("MEMB_POCKET_OFF", "lab, other ,Bad Id")], || {
            let s = Switches::from_config(&Config::default());
            assert_eq!(s.check_node_tool("lab", false), Err(POCKET_OFF_ENV));
            assert_eq!(s.check_node_tool("other", true), Err(POCKET_OFF_ENV));
            assert_eq!(
                s.check_node_tool("third", true),
                Ok(()),
                "only the listed pockets"
            );
        });
        with_env(&[], || {
            let s = Switches::from_config(&cfg(
                "[pockets]\noff = [\"lab\"]\nread_only = [\"notes\"]\n",
            ));
            assert_eq!(s.check_node_tool("lab", false), Err(POCKET_OFF_CONFIG));
            assert_eq!(
                s.check_node_tool("notes", false),
                Ok(()),
                "read-only still reads"
            );
            assert_eq!(s.check_node_tool("notes", true), Err(POCKET_READ_ONLY));
            assert_eq!(s.check_node_tool("lab2", true), Ok(()));
        });
    }

    #[test]
    fn the_environment_beats_the_config_and_memb_off_is_exactly_one() {
        with_env(&[("MEMB_OFF", "1")], || {
            assert!(Switches::from_config(&Config::default()).is_all_off())
        });
        for not in ["0", "true", "", "yes"] {
            with_env(&[("MEMB_OFF", not)], || assert!(!all_off(), "{not:?}"));
        }
        with_env(&[("MEMB_POCKETS", "0")], || {
            // the config says on; the environment says off: off wins
            let s = Switches::from_config(&cfg("[pockets]\nenabled = true\n"));
            assert_eq!(s.pockets_off_reason(), Some(POCKETS_OFF_ENV));
        });
    }

    #[test]
    fn a_config_that_cannot_be_read_keeps_the_last_switches() {
        with_env(&[], || {
            let dir = std::env::temp_dir().join(format!("memb_switches_{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("config.toml"), "[pockets]\noff = [\"lab\"]\n").unwrap();
            let first = Switches::from_config(&Config::default()).refresh(&dir);
            assert_eq!(first.check_node_tool("lab", false), Err(POCKET_OFF_CONFIG));
            std::fs::write(dir.join("config.toml"), "[pockets\noff = broken").unwrap();
            let kept = first.refresh(&dir);
            assert_eq!(
                kept.check_node_tool("lab", false),
                Err(POCKET_OFF_CONFIG),
                "a broken file does not drop a switch"
            );
            std::fs::write(dir.join("config.toml"), "[pockets]\noff = []\n").unwrap();
            assert_eq!(
                kept.refresh(&dir).check_node_tool("lab", false),
                Ok(()),
                "a valid file is followed"
            );
            let _ = std::fs::remove_dir_all(&dir);
        });
    }
}
