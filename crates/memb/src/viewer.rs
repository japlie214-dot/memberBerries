use crate::switches::Switches;
use memb_store::{check_pocket_id, Store, MEMORY_POCKET};
use serde_json::Value;

pub const HTML: &str = include_str!("viewer.html");

/// The whole graph of one pocket: the Memory Pocket by default, or `pocket=<id>`; `retired=1` adds
/// the superseded and retracted nodes. A pocket the owner switched off is not opened.
pub fn graph(store: &Store, sw: &Switches, args: &Value) -> Result<Value, String> {
    let args = args.as_object().ok_or("invalid arguments")?;
    if args
        .keys()
        .any(|k| !matches!(k.as_str(), "pocket" | "retired"))
    {
        return Err("unexpected argument".into());
    }
    let retired = match args.get("retired").and_then(Value::as_str) {
        None => false,
        Some("1") => true,
        Some(_) => return Err("retired is 1 or absent".into()),
    };
    let pocket = args
        .get("pocket")
        .map(|v| v.as_str().ok_or("invalid pocket"))
        .transpose()?
        .unwrap_or(MEMORY_POCKET);
    let read_err = || "Cannot read the local store.".to_string();
    let mut graph = if pocket == MEMORY_POCKET {
        store.graph(retired).map_err(|_| read_err())?
    } else {
        check_pocket_id(pocket).map_err(|_| "no such pocket".to_string())?;
        if sw.pockets_off_reason().is_some() || sw.pocket_off_reason(pocket).is_some() {
            return Err("that pocket is switched off by the owner".into());
        }
        let (opened, meta) =
            Store::open_pocket(store.root(), pocket).map_err(|_| "no such pocket".to_string())?;
        if !meta.enabled {
            return Err("that pocket is switched off by the owner".into());
        }
        opened.graph(retired).map_err(|_| read_err())?
    };
    graph["pocket"] = Value::String(pocket.to_string());
    graph["retired_included"] = Value::Bool(retired);
    Ok(graph)
}

/// The pockets and their state, or one pocket in detail (`id=`): the reply of `list_pockets`.
pub fn pockets(store: &Store, sw: &Switches, args: &Value) -> Result<Value, String> {
    let args = args.as_object().ok_or("invalid arguments")?;
    if args.keys().any(|k| k != "id") {
        return Err("unexpected argument".into());
    }
    crate::pockets::call("list_pockets", args.clone(), store.root(), store, sw)
        .map_err(|e| e.into_owned())
}

/// The forms, or one form in detail (`form=`): the reply of `describe_form`.
pub fn forms(store: &Store, sw: &Switches, args: &Value) -> Result<Value, String> {
    let args = args.as_object().ok_or("invalid arguments")?;
    if args.keys().any(|k| k != "form") {
        return Err("unexpected argument".into());
    }
    let mut reply = crate::pockets::call("describe_form", args.clone(), store.root(), store, sw)
        .map_err(|e| e.into_owned())?;
    // The ready-made template repeats the definition; the page shows the definition itself.
    // A form's own `instruction` stays: it is text written by whoever defined the form, shown as text.
    if let Some(object) = reply.as_object_mut() {
        object.remove("template");
    }
    Ok(reply)
}

pub fn snapshot(store: &Store, args: &Value) -> Result<Value, &'static str> {
    let args = args.as_object().ok_or("invalid arguments")?;
    if args
        .keys()
        .any(|k| !matches!(k.as_str(), "query" | "after"))
    {
        return Err("unexpected argument");
    }
    let query = args
        .get("query")
        .map(|v| v.as_str().ok_or("invalid query"))
        .transpose()?;
    if query.is_some_and(|q| q.len() > 512) {
        return Err("query exceeds 512 bytes");
    }
    let after = args
        .get("after")
        .map(|v| {
            v.as_str()
                .filter(|s| !s.is_empty() && s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|s| s.parse::<u64>().ok())
                .ok_or("invalid page cursor")
        })
        .transpose()?;
    let mut page = store
        .snapshot(query, after)
        .map_err(|_| "Cannot read the local store.")?;
    if let Some(nodes) = page.get_mut("nodes").and_then(Value::as_array_mut) {
        for node in nodes {
            if let Some(id) = node.get("id").and_then(Value::as_u64) {
                node["id"] = Value::String(id.to_string());
            }
            // The page draws one line per out-edge; it reads them as `parents` (string ids).
            let parents: Vec<Value> = node
                .get("edges")
                .and_then(Value::as_array)
                .map(|edges| {
                    edges
                        .iter()
                        .filter(|e| e.get("dir").is_none_or(|d| d == "out"))
                        .filter_map(|e| e.get("to").and_then(Value::as_u64))
                        .map(|id| Value::String(id.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            node["parents"] = Value::Array(parents);
        }
    }
    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn snapshots_allow_bounded_navigation_and_search() {
        let root = std::env::temp_dir().join(format!(
            "memb-viewer-page-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = Store::open(&root).unwrap();
        for i in 0..13 {
            let draft = serde_json::from_value(
                json!({"title":format!("Node {i}"),"desc":"Synthetic", "form":"topic"}),
            )
            .unwrap();
            store.remember(draft).unwrap();
        }
        let first = snapshot(&store, &json!({})).unwrap();
        assert_eq!(first["nodes"].as_array().unwrap().len(), 12);
        assert_eq!(first["nodes"][0]["id"], "1");
        let second = snapshot(&store, &json!({"after":first["next"]})).unwrap();
        assert_eq!(second["nodes"].as_array().unwrap().len(), 1);
        assert_eq!(second["nodes"][0]["id"], "13");
        assert!(second["next"].is_null());
        let search = snapshot(&store, &json!({"query":"Node 12"})).unwrap();
        assert_eq!(search["nodes"][0]["id"], "13");
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_page_gets_one_parents_entry_per_out_edge_as_string_ids() {
        let root = std::env::temp_dir().join(format!(
            "memb-viewer-edges-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = Store::open(&root).unwrap();
        let topic = store
            .remember(
                serde_json::from_value(json!({"title":"Topic","desc":"Synthetic","form":"topic"}))
                    .unwrap(),
            )
            .unwrap();
        store
            .remember(
                serde_json::from_value(
                    json!({"title":"Fact","desc":"Synthetic","form":"fact","edges":[{"to":topic.id,"label":"inside"}]}),
                )
                .unwrap(),
            )
            .unwrap();
        let page = snapshot(&store, &json!({})).unwrap();
        let nodes = page["nodes"].as_array().unwrap();
        assert_eq!(nodes[0]["parents"], json!([]), "a topic points at nothing");
        assert_eq!(nodes[1]["parents"], json!([topic.id.to_string()]));
        assert_eq!(
            nodes[1]["edges"][0]["label"], "inside",
            "the page data keeps the label"
        );
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }
}
