//! Why a tool call ran (or did not), for the chip on its row: `{by: judge|allowed|isolated|you|declined|blocked, note?, judge?}`.

use serde_json::{json, Value};

/// `recorded`: what [`crate::judge::approve`] decided, None when nothing had to be asked.
pub fn of(recorded: Option<Value>, name: &str, args: &Value, result: &Value, defs: &[Value]) -> Value {
    if name.ends_with("run_shell") {
        // the isolated run and its cards are inside the tool, so its result tells
        if result["isolated"] == true {
            if result["stale"] == true {
                return json!({"by": "declined", "note": "The files changed during the review: nothing was written"});
            }
            // the reviewer's say, also when it came to a card after it
            if let Some(w) = recorded.as_ref().filter(|w| !w["judge"].is_null()) {
                return w.clone();
            }
            return match (result["changes"].as_array().is_some_and(|c| !c.is_empty()), result["applied"] == true) {
                (false, _) => json!({"by": "isolated"}),
                (true, true) => json!({"by": "you", "note": "You applied its changes"}),
                (true, false) => json!({"by": "declined", "note": "You discarded its changes"}),
            };
        }
        if result["asked"] == true {
            return json!({"by": "you"});
        }
        if result["error"] == crate::shell::NOT_ALLOWED {
            return json!({"by": "declined"});
        }
    }
    if name.ends_with("write_file") || name.ends_with("edit_file") {
        // so are the cards of the file tools
        if result["artifact"].is_string() {
            return json!({"by": "artifact", "note": "Written in the artifacts folder, which needs no OK"});
        }
        if result["isolated"] == true {
            return json!({"by": "isolated", "note": "Written only to the conversation's /tmp"});
        }
        return recorded.unwrap_or_else(|| json!({"by": "allowed", "note": "Nothing was written"}));
    }
    if let Some(w) = recorded {
        return w;
    }
    let (target, _) = crate::judge::target(name, args);
    let note = match defs.iter().find(|d| d["name"].as_str() == Some(target.as_str())) {
        Some(d) if d["annotations"]["readOnlyHint"] == true => "Read-only tool",
        Some(_) => "Set to Auto in Settings > AI tools",
        None if name.ends_with("run_shell") => "Every command is on the allowed list",
        None if name.ends_with("read_file") => "Reads like cat, which is on the allowed list",
        None if name.ends_with("web_fetch") => "Nothing from this PC had been read yet",
        None => "Built into the agent",
    };
    json!({"by": "allowed", "note": note})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_who_let_it_run() {
        let defs = vec![json!({"name": "irori.status", "annotations": {"readOnlyHint": true}}), json!({"name": "irori.volume_set"})];
        let by = |r: Option<Value>, n: &str, res: Value| of(r, n, &json!({}), &res, &defs);
        assert_eq!(by(None, "irori__status", json!({}))["note"], "Read-only tool");
        assert_eq!(by(None, "irori__volume_set", json!({}))["note"], "Set to Auto in Settings > AI tools");
        assert_eq!(by(None, "search_memory", json!({}))["note"], "Built into the agent");
        assert_eq!(by(Some(json!({"by": "judge"})), "irori__volume_set", json!({}))["by"], "judge");
        assert_eq!(by(None, "run_shell", json!({"isolated": true, "changes": []}))["by"], "isolated");
        assert_eq!(by(None, "run_shell", json!({"isolated": true, "changes": [1], "applied": true}))["by"], "you");
        assert_eq!(by(None, "agent.run_shell", json!({"isolated": true, "changes": [1], "applied": false}))["by"], "declined");
        assert_eq!(by(Some(json!({"by": "blocked", "judge": {}})), "run_shell", json!({"isolated": true, "changes": [1], "applied": false}))["by"], "blocked");
        assert_eq!(by(Some(json!({"by": "judge", "judge": {}})), "run_shell", json!({"isolated": true, "changes": [1], "applied": false, "stale": true}))["by"], "declined");
        assert_eq!(by(Some(json!({"by": "you", "judge": null})), "run_shell", json!({"isolated": true, "changes": [1], "applied": true}))["note"], "You applied its changes");
        assert_eq!(by(None, "agent.write_file", json!({"isolated": true}))["by"], "isolated");
        assert_eq!(by(Some(json!({"by": "you"})), "edit_file", json!({"applied": true}))["by"], "you");
        assert_eq!(by(None, "edit_file", json!({"error": "no such file"}))["by"], "allowed");
        assert_eq!(by(None, "run_shell", json!({"error": crate::shell::NOT_ALLOWED}))["by"], "declined");
    }
}
