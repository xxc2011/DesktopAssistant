use crate::app_info;
use chrono::{Datelike, Local, NaiveDateTime};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use uuid::Uuid;

pub const MAX_SHOW: usize = 20;
pub const MAX_KEEP: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TodoItem {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub done: bool,
    #[serde(default = "now_local_naive")]
    pub created_at: NaiveDateTime,
    #[serde(default)]
    pub done_at: Option<NaiveDateTime>,
}

fn now_local_naive() -> NaiveDateTime {
    Local::now().naive_local()
}

impl TodoItem {
    pub fn time_text(&self) -> String {
        let dt = if self.done {
            self.done_at.unwrap_or(self.created_at)
        } else {
            self.created_at
        };
        let today = Local::now().date_naive();
        let d = dt.date();
        if d == today {
            dt.format("今天 %H:%M").to_string()
        } else if Some(d) == today.pred_opt() {
            "昨天".to_string()
        } else if d.year() == today.year() {
            format!("{}月{}日", d.month(), d.day())
        } else {
            dt.format("%Y-%m-%d").to_string()
        }
    }

    fn sort_time(&self) -> NaiveDateTime {
        if self.done {
            self.done_at.unwrap_or(self.created_at)
        } else {
            self.created_at
        }
    }
}

struct State {
    loaded_dir: Option<PathBuf>,
    items: Vec<TodoItem>,
}

static STATE: Lazy<Mutex<State>> = Lazy::new(|| {
    Mutex::new(State {
        loaded_dir: None,
        items: Vec::new(),
    })
});

pub fn file_path() -> PathBuf {
    app_info::data_dir().join("todos.json")
}

fn ensure_loaded_locked(st: &mut State) {
    let dir = app_info::data_dir();
    if st.loaded_dir.as_ref() == Some(&dir) {
        return;
    }
    st.loaded_dir = Some(dir.clone());
    st.items.clear();
    let path = dir.join("todos.json");
    if !path.exists() {
        return;
    }
    match fs::read_to_string(&path) {
        Ok(raw) => {
            let trimmed = raw.trim_start_matches('\u{feff}');
            match serde_json::from_str::<Vec<TodoItem>>(trimmed) {
                Ok(mut list) => {
                    for it in &mut list {
                        if it.id.trim().is_empty() {
                            it.id = Uuid::new_v4().simple().to_string()[..8].to_string();
                        }
                    }
                    st.items = list;
                }
                Err(e) => {
                    let stamp = Local::now().format("%Y%m%d-%H%M%S");
                    let bak = dir.join(format!("todos.json.corrupt-{}", stamp));
                    let _ = fs::copy(&path, &bak);
                    crate::diag::error(&format!("todos.json 损坏，已备份到 {:?}: {}", bak, e));
                }
            }
        }
        Err(e) => {
            crate::diag::error(&format!("读取 todos.json 失败: {}", e));
        }
    }
}

fn save_locked(st: &State) {
    let path = file_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(&st.items) {
        let _ = fs::write(&path, json.as_bytes());
    }
}

fn trim_locked(st: &mut State) {
    if st.items.len() <= MAX_KEEP {
        return;
    }
    // Drop oldest done items first
    while st.items.len() > MAX_KEEP {
        if let Some((idx, _)) = st
            .items
            .iter()
            .enumerate()
            .filter(|(_, x)| x.done)
            .min_by_key(|(_, x)| x.sort_time())
        {
            st.items.remove(idx);
        } else if let Some((idx, _)) = st
            .items
            .iter()
            .enumerate()
            .min_by_key(|(_, x)| x.created_at)
        {
            st.items.remove(idx);
        } else {
            break;
        }
    }
}

pub fn reload() {
    let mut st = STATE.lock();
    st.loaded_dir = None;
    ensure_loaded_locked(&mut st);
}

pub fn all() -> Vec<TodoItem> {
    let mut st = STATE.lock();
    ensure_loaded_locked(&mut st);
    st.items.clone()
}

pub fn pending_count() -> usize {
    let mut st = STATE.lock();
    ensure_loaded_locked(&mut st);
    st.items.iter().filter(|x| !x.done).count()
}

pub fn done_count() -> usize {
    let mut st = STATE.lock();
    ensure_loaded_locked(&mut st);
    st.items.iter().filter(|x| x.done).count()
}

pub fn recent(limit: usize) -> Vec<TodoItem> {
    let mut st = STATE.lock();
    ensure_loaded_locked(&mut st);
    let mut list = st.items.clone();
    list.sort_by(|a, b| {
        a.done
            .cmp(&b.done)
            .then_with(|| b.sort_time().cmp(&a.sort_time()))
    });
    let cap = limit.clamp(1, MAX_SHOW);
    list.truncate(cap);
    list
}

pub fn add(text: &str) -> Option<TodoItem> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut st = STATE.lock();
    ensure_loaded_locked(&mut st);
    let item = TodoItem {
        id: Uuid::new_v4().simple().to_string()[..8].to_string(),
        text: trimmed.to_string(),
        done: false,
        created_at: now_local_naive(),
        done_at: None,
    };
    st.items.push(item.clone());
    trim_locked(&mut st);
    save_locked(&st);
    Some(item)
}

pub fn toggle(id: &str) -> bool {
    let mut st = STATE.lock();
    ensure_loaded_locked(&mut st);
    if let Some(it) = st.items.iter_mut().find(|x| x.id == id) {
        it.done = !it.done;
        it.done_at = if it.done { Some(now_local_naive()) } else { None };
        save_locked(&st);
        true
    } else {
        false
    }
}

pub fn remove(id: &str) -> bool {
    let mut st = STATE.lock();
    ensure_loaded_locked(&mut st);
    let before = st.items.len();
    st.items.retain(|x| x.id != id);
    if st.items.len() != before {
        save_locked(&st);
        true
    } else {
        false
    }
}

pub fn clear_done() -> usize {
    let mut st = STATE.lock();
    ensure_loaded_locked(&mut st);
    let before = st.items.len();
    st.items.retain(|x| !x.done);
    let removed = before - st.items.len();
    if removed > 0 {
        save_locked(&st);
    }
    removed
}
