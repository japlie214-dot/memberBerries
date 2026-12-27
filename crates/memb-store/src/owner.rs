//! The topic "About Owner": what is about the person themself hangs under it. Every Memory Pocket has it,
//! with the same ULID everywhere, so that two machines that share memories hold one, not two.
use super::{Store, DEFAULT_POCKET};
use memb_core::{Draft, Form, NodeStatus};
use std::collections::BTreeMap;

pub const TITLE: &str = "About Owner";
pub const DESC: &str = "The person this memory belongs to: how they like work done, their standing wishes, tastes and habits.";
/// Part of the format: it never changes.
pub const UID: &str = "01KDFA0WNER0000000000MEMB0";
impl Store {
    /// The id of the topic, which is made when it is missing. A topic of that name that is there
    /// already becomes this one. One the person took out stays out.
    pub fn owner_topic(&self) -> Result<u64, String> {
        if self.pocket != DEFAULT_POCKET {
            return Err("only the Memory Pocket has the topic About Owner".into());
        }
        if let Some(id) = self.with_db(|db| Self::number_of(db, UID))? {
            return Ok(id);
        }
        let all = self.load_all_nodes()?;
        let named = all.values().find(|n| {
            n.form == Form::Topic
                && n.status == NodeStatus::Active
                && n.title.trim().eq_ignore_ascii_case(TITLE)
        });
        let id = match named {
            Some(n) => n.id,
            None => {
                let draft = Draft {
                    title: TITLE.into(),
                    desc: DESC.into(),
                    form: Form::Topic,
                    edges: Vec::new(),
                    properties: BTreeMap::new(),
                };
                self.remember(draft)?.id
            }
        };
        self.with_db(|db| Self::rename_uid(db, id, UID))?;
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use memb_core::EdgeSpec;

    struct Dir(std::path::PathBuf);
    impl Dir {
        fn new(name: &str) -> Self {
            let d = std::env::temp_dir().join(format!("memb_owner_{name}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Self(d)
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn draft(title: &str, form: Form, to: &[u64]) -> Draft {
        Draft {
            title: title.into(),
            desc: format!("{title}, in one sentence."),
            form,
            edges: to.iter().map(|id| EdgeSpec::to(*id)).collect(),
            properties: BTreeMap::new(),
        }
    }

    #[test]
    fn a_fresh_pocket_gets_the_topic_once() {
        let d = Dir::new("fresh");
        let store = Store::open(&d.0).unwrap();
        let id = store.owner_topic().unwrap();
        assert_eq!(store.owner_topic().unwrap(), id);
        assert_eq!(Store::open(&d.0).unwrap().owner_topic().unwrap(), id);
        let all = store.load_all_nodes().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(
            (all[&id].title.as_str(), all[&id].form),
            (TITLE, Form::Topic)
        );
    }

    #[test]
    fn a_topic_of_that_name_becomes_it_with_all_that_hangs_under_it() {
        let d = Dir::new("named");
        let store = Store::open(&d.0).unwrap();
        store.remember(draft("Boats", Form::Topic, &[])).unwrap();
        let own = store.remember(draft(TITLE, Form::Topic, &[])).unwrap().id;
        let fact = store
            .remember(draft("Likes red", Form::Fact, &[own]))
            .unwrap();
        assert_eq!(store.owner_topic().unwrap(), own);
        let all = store.load_all_nodes().unwrap();
        assert_eq!((all.len(), all[&fact.id].edges[0].to), (3, own));
    }

    #[test]
    fn a_topic_that_was_taken_out_does_not_come_back() {
        let d = Dir::new("out");
        let store = Store::open(&d.0).unwrap();
        let id = store.owner_topic().unwrap();
        store.retract(id, None, false).unwrap();
        assert_eq!(store.owner_topic().unwrap(), id);
        assert_eq!(store.load_all_nodes().unwrap().len(), 1);
    }
}
