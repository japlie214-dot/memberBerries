//! What memb knows about the project a session works in, as one short line per memory. A host
//! gets it when a session starts and after it compacted one, and a memory added in the meantime
//! comes with the next prompt. No search and no model is involved: the folder's name picks the
//! topics. So a rule of the project ("deploy with X") is there before an agent chooses a way, not
//! only when a prompt happens to sound like it.

use memb_core::{Form, Node, NodeStatus};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Folder names that say nothing about what is in them.
const NO_NAME: [&str; 22] = [
    "app",
    "apps",
    "code",
    "desktop",
    "dev",
    "docs",
    "documents",
    "downloads",
    "home",
    "main",
    "new",
    "project",
    "projects",
    "repo",
    "repos",
    "scratch",
    "src",
    "temp",
    "test",
    "tests",
    "tmp",
    "work",
];

/// The text is said in the agent's place of reading, so it has to say how binding it is. Measured with
/// a small and a large model: a heading that called the lines mere background made the small one pass over the right line.
pub fn heading(project: &str) -> String {
    format!("How this project ({project}) is done, from the user's memory (memb), newest first. Before you choose a tool or a way to do something, look here: where a line names the tool or the way, use that one, unless the user says otherwise. `inspect` an id for the details.")
}

pub fn heading_of_new(project: &str) -> String {
    format!("New in the memory of this project ({project}):")
}

/// Lower-case words; `parcelBoard` and `parcel-relay` are two words each when `humps` is set.
fn words(text: &str, humps: bool) -> Vec<String> {
    let mut all = vec![String::new()];
    let mut before = ' ';
    for c in text.chars() {
        if !c.is_alphanumeric() || (humps && c.is_uppercase() && before.is_lowercase()) {
            all.push(String::new());
        }
        if c.is_alphanumeric() {
            if let Some(last) = all.last_mut() {
                last.extend(c.to_lowercase());
            }
        }
        before = c;
    }
    all.retain(|w| !w.is_empty());
    all
}

/// How many of the first words make up `name` when they are written as one.
fn opens_with(words: &[String], name: &str) -> bool {
    let mut left = name;
    for w in words {
        match left.strip_prefix(w.as_str()) {
            Some("") => return true,
            Some(rest) => left = rest,
            None => return false,
        }
    }
    false
}

/// The folder a session belongs to: the root of its repository (of the main one, for a worktree),
/// otherwise the folder itself.
fn home_of(cwd: &Path) -> PathBuf {
    for dir in cwd.ancestors() {
        let git = dir.join(".git");
        if git.is_dir() {
            return dir.to_owned();
        }
        if let Ok(text) = std::fs::read_to_string(&git) {
            // A worktree: `gitdir: C:/Projects/thing/.git/worktrees/name`.
            let main = text
                .trim()
                .strip_prefix("gitdir: ")
                .and_then(|p| p.split_once("/.git/worktrees/"))
                .map(|(main, _)| PathBuf::from(main));
            return main.unwrap_or_else(|| dir.to_owned());
        }
    }
    cwd.to_owned()
}

/// The name of the project and what is known about it: facts first, then claims, each newest first.
pub fn known<'a>(nodes: &'a BTreeMap<u64, Node>, cwd: &Path) -> Option<(String, Vec<&'a Node>)> {
    let home = home_of(cwd);
    let project = home.file_name()?.to_str()?.to_owned();
    let name = words(&project, false).concat();
    if name.chars().count() < 3 || NO_NAME.contains(&name.as_str()) {
        return None;
    }
    let parts = words(&project, true);
    let active = || nodes.values().filter(|n| n.status == NodeStatus::Active);
    let topics: BTreeSet<u64> = active()
        .filter(|n| n.form == Form::Topic)
        .filter(|n| {
            let title = words(&n.title, false);
            let is_it = |p: &serde_json::Value| {
                p.as_str()
                    .is_some_and(|p| words(p, false).concat() == name)
            };
            let named = n.properties.get("project");
            opens_with(&title, &name)
                || named.is_some_and(|p| is_it(p) || p.as_array().is_some_and(|l| l.iter().any(is_it)))
                // The folder `acmeLighthouse` is about the topic "Lighthouse".
                || (title.concat().chars().count() >= 6
                    && parts.windows(title.len().max(1)).any(|w| w == title))
        })
        .map(|n| n.id)
        .collect();
    let about = |n: &Node, ids: &BTreeSet<u64>| n.edges.iter().any(|e| ids.contains(&e.to));
    let facts: Vec<&Node> = active()
        .filter(|n| n.form == Form::Fact)
        .filter(|n| {
            let title = words(&n.title, false);
            // A short name ("web", "api") is an ordinary word in the titles of others.
            let telling = name.chars().count() >= 5;
            about(n, &topics)
                || (telling && (0..title.len()).any(|i| opens_with(&title[i..], &name)))
        })
        .collect();
    let ids: BTreeSet<u64> = facts.iter().map(|n| n.id).collect();
    let claims: Vec<&Node> = active()
        .filter(|n| n.form == Form::Claim && about(n, &ids))
        .collect();
    let mut all = Vec::with_capacity(facts.len() + claims.len());
    for mut part in [facts, claims] {
        part.sort_by_key(|n| (std::cmp::Reverse(n.updated_at_ms), n.id));
        all.extend(part);
    }
    (!all.is_empty()).then_some((project, all))
}

/// The heading and a line per memory, as many as fit; the last line counts the rest.
pub fn list(heading: &str, nodes: &[&Node], budget: usize) -> (String, usize) {
    let mut text = heading.to_owned();
    let mut shown = 0;
    for n in nodes {
        let line = format!("\n#{} {}", n.id, n.title.replace(['\n', '\r'], " "));
        // Room for the last line.
        if text.len() + line.len() + 60 > budget {
            break;
        }
        text += &line;
        shown += 1;
    }
    if shown < nodes.len() {
        text += &format!("\n(+{} more: `search` finds them)", nodes.len() - shown);
    }
    (text, shown)
}

/// A title as a number, to see whether a line has changed since it was shown.
pub fn stamp(title: &str) -> u64 {
    title.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use memb_core::Draft;
    use memb_store::Store;

    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_folder_finds_the_memories_of_its_project_and_no_others() {
        let root = std::env::temp_dir().join(format!("memb-project-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let root = Scratch(root);
        let store = Store::open(&root.0.join("data")).unwrap();
        let add = |form: Form, title: &str, to: &[u64]| {
            let edge = |id: &u64| memb_core::EdgeSpec {
                to: *id,
                label: None,
                dir: Default::default(),
            };
            let draft = Draft {
                title: title.into(),
                desc: format!("About: {title}"),
                form,
                edges: to.iter().map(edge).collect(),
                properties: BTreeMap::new(),
            };
            store.remember(draft).unwrap().id
        };
        let pier = add(Form::Topic, "PierConsole MCP and views", &[]);
        let watch = add(Form::Topic, "Lighthouse", &[]);
        let relay = add(Form::Topic, "Parcel Relay", &[]);
        let deploy = add(Form::Fact, "Deployments use hcx", &[pier]);
        let limit = add(Form::Claim, "hcx needs the owner role", &[deploy]);
        let other = add(Form::Fact, "The dashboard is read-only", &[watch]);
        let tests = add(
            Form::Fact,
            "Windows tests of PierConsole avoid short paths",
            &[watch],
        );
        let handoff = add(Form::Fact, "Handoffs are written down", &[relay]);
        let page = add(Form::Fact, "The web page is drawn by hcx", &[pier]);
        let mut nodes = store.load_all_nodes().unwrap();
        // The project of a topic may be one name or several.
        let several = serde_json::json!(["Other Thing", "tooling-kit"]);
        let topic = nodes.get_mut(&relay).unwrap();
        topic.properties.insert("project".into(), several);
        let ids = |folder: &Path| {
            let found = known(&nodes, folder).map(|(_, n)| n).unwrap_or_default();
            let mut ids: Vec<u64> = found.iter().map(|n| n.id).collect();
            ids.sort_unstable();
            ids
        };
        let folder = |path: &str| {
            let path = root.0.join(path);
            std::fs::create_dir_all(&path).unwrap();
            path
        };
        // Anywhere inside the repository, and in a worktree of it elsewhere.
        folder("pierConsole/.git");
        let all = [deploy, limit, tests, page];
        assert_eq!(ids(&folder("pierConsole/web/src")), all);
        let tree = folder("elsewhere/tree-1");
        let main = root
            .0
            .join("pierConsole")
            .display()
            .to_string()
            .replace('\\', "/");
        std::fs::write(
            tree.join(".git"),
            format!("gitdir: {main}/.git/worktrees/tree-1\n"),
        )
        .unwrap();
        assert_eq!(ids(&tree), all);
        // A claim comes after the facts.
        assert_eq!(known(&nodes, &tree).unwrap().1.last().unwrap().id, limit);
        // Other ways to write a name; part of a word is not a name.
        assert_eq!(ids(&folder("oldLighthouse")), [other, tests]);
        assert_eq!(ids(&folder("parcel-relay")), [handoff]);
        assert_eq!(ids(&folder("toolingKit")), [handoff]);
        for nothing in [
            "pier",
            "pierConsoles",
            "mcp",
            "views",
            "web",
            "dashboard-api",
            "src",
            "temp",
            "unknown",
        ] {
            assert!(ids(&folder(nothing)).is_empty(), "{nothing}");
        }
    }

    #[test]
    fn a_list_keeps_to_its_budget_and_counts_the_rest() {
        let node = |id: u64| -> Node {
            serde_json::from_value(serde_json::json!({
                "id": id, "title": format!("rule number {id}"), "desc": "d", "form": "topic"
            }))
            .unwrap()
        };
        let nodes: Vec<Node> = (1..=50).map(node).collect();
        let nodes: Vec<&Node> = nodes.iter().collect();
        let (text, shown) = list("Head", &nodes, 300);
        assert!(text.len() <= 300, "{}", text.len());
        assert!(text.starts_with("Head\n#1 rule number 1\n#2 "));
        assert!(text.ends_with(&format!("\n(+{} more: `search` finds them)", 50 - shown)));
        let (text, shown) = list("Head", &nodes[..2], 300);
        assert_eq!(
            (text.as_str(), shown),
            ("Head\n#1 rule number 1\n#2 rule number 2", 2)
        );
    }
}
