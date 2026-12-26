//! What Azalea's own AI chat left behind. It went away in 0.5.0; its chats
//! stay on this computer until they are deleted, and can be saved to a file.

use serde_json::Value;

use crate::kv;

/// The newer store is a list of chats, the older one a list per terminal.
const CHATS: &str = "azalea-ai-chats-v2";
const CHATS_BEFORE: &str = "azalea-ai-chats-v1";
const MEMORY: &str = "azalea-ai-memory-v1";

fn read(key: &str) -> Value {
    let raw = kv::get(key).unwrap_or_default();
    serde_json::from_str(&raw).unwrap_or_default()
}

fn chats() -> Vec<Value> {
    match read(CHATS) {
        Value::Array(all) => all,
        _ => match read(CHATS_BEFORE) {
            Value::Object(all) => {
                let lists = all.into_values().filter_map(|list| match list {
                    Value::Array(list) => Some(list),
                    _ => None,
                });
                lists.flatten().collect()
            }
            _ => Vec::new(),
        },
    }
}

pub fn count() -> usize {
    chats().len()
}

/// All of them as text to read.
pub fn as_text() -> String {
    let memory = match read(MEMORY) {
        Value::Array(notes) => notes,
        _ => Vec::new(),
    };
    write_down(&chats(), &memory)
}

fn write_down(chats: &[Value], memory: &[Value]) -> String {
    let mut out = String::from("# Chats from Azalea\n");
    for chat in chats {
        let title = chat["title"].as_str().filter(|t| !t.trim().is_empty());
        out.push_str(&format!("\n## {}\n", title.unwrap_or("Chat")));
        let at = chat["createdAt"].as_i64().filter(|at| *at > 0);
        if let Some(at) = at.and_then(chrono::DateTime::from_timestamp_millis) {
            let at = at.with_timezone(&chrono::Local);
            out.push_str(&format!("\n{}\n", at.format("%-d %B %Y, %H:%M")));
        }
        for message in chat["messages"].as_array().into_iter().flatten() {
            let who = match message["role"].as_str() {
                Some("user") => "You",
                Some("assistant") => "AI",
                _ => continue,
            };
            // What a command printed, sent back to the AI.
            if message["internal"] == true {
                continue;
            }
            let text = message["content"].as_str().unwrap_or("").trim();
            out.push_str(&format!("\n**{who}:** {text}\n"));
        }
    }
    if !memory.is_empty() {
        out.push_str("\n## What it was told to remember\n\n");
        for note in memory {
            out.push_str(&format!("- {}\n", note["text"].as_str().unwrap_or("")));
        }
    }
    out
}

/// Deletes them, with the pictures in them.
pub fn delete() {
    for key in [CHATS, CHATS_BEFORE, MEMORY] {
        kv::remove(key);
    }
    let _ = std::fs::remove_dir_all(kv::data_dir().join("ai-attachments"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_chat_reads_like_one() {
        let chats = [json!({
            "title": "Full disk",
            "messages": [
                { "role": "user", "content": "What fills it?" },
                { "role": "assistant", "content": "Old logs.\n" },
                { "role": "user", "content": "$ du -sh", "internal": true },
            ],
        })];
        let memory = [json!({ "text": "Uses Fedora" })];
        assert_eq!(
            write_down(&chats, &memory),
            "# Chats from Azalea\n\n## Full disk\n\n**You:** What fills it?\n\n**AI:** Old logs.\n\n## What it was told to remember\n\n- Uses Fedora\n"
        );
    }
}
