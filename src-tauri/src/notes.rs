// 笔记文件操作：对应 Electron 版 main.js 里的 listPages / writeCurrentPage / pageTitle 等。
// 注意 writeCurrentPage 保留了 v1.8.1 的数据安全修复：只有「这一页确实载入过」时才允许空页回收。

use crate::store::Store;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn set_key(v: &mut Value, key: &str, val: Value) {
    if let Some(obj) = v.as_object_mut() {
        obj.insert(key.to_string(), val);
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 读取文件首行作为标题（只读前 512 字节，避免大文件开销）
pub fn page_title(file: &Path) -> String {
    let bytes = match fs::read(file) {
        Ok(b) => b,
        Err(_) => return String::new(),
    };
    let head = &bytes[..bytes.len().min(512)];
    let text = String::from_utf8_lossy(head);
    let first = text
        .trim_start_matches('\u{feff}')
        .split('\n')
        .next()
        .unwrap_or("")
        .trim_end_matches('\r');
    let stripped = strip_tags(&strip_heading(first));
    stripped.trim().to_string()
}

fn strip_heading(s: &str) -> String {
    let t = s.trim_start();
    if !t.starts_with('#') {
        return t.to_string();
    }
    let hashes = t.chars().take_while(|c| *c == '#').count();
    if hashes > 6 {
        return t.to_string();
    }
    t[hashes..].trim_start().to_string()
}

/// 去掉行内 HTML 标签（对应 Electron 版的 replace(/<[^>]*>?/g, '')）
fn strip_tags(s: &str) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    for c in s.chars() {
        match c {
            '<' => depth += 1,
            '>' => {
                if depth > 0 {
                    depth -= 1;
                }
            }
            _ => {
                if depth == 0 {
                    out.push(c);
                }
            }
        }
    }
    out
}

pub fn safe_folder_path(store: &Store, path: &str) -> Option<PathBuf> {
    let folder = PathBuf::from(path);
    let relative = folder.strip_prefix(&store.notes_dir).ok()?;
    let mut parent = store.notes_dir.clone();
    for (i, part) in relative.components().enumerate() {
        let std::path::Component::Normal(name) = part else {
            return None;
        };
        if i == 0 && name.eq_ignore_ascii_case("assets") {
            return None;
        }
        parent.push(name);
        let metadata = fs::symlink_metadata(&parent).ok()?;
        if !metadata.is_dir() || is_link(&metadata) {
            return None;
        }
    }
    parent.is_dir().then_some(parent)
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Windows junctions are reparse points too.
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

pub fn safe_page_path(store: &Store, path: &str) -> Option<PathBuf> {
    let file = PathBuf::from(path);
    safe_folder_path(store, file.parent()?.to_str()?)?;
    if !file.extension()?.eq_ignore_ascii_case("md") {
        return None;
    }
    let metadata = fs::symlink_metadata(&file).ok()?;
    (metadata.is_file() && !is_link(&metadata)).then_some(file)
}

pub fn valid_folder_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|suffix| {
                matches!(suffix, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
            })
        });
    !name.is_empty() && !name.ends_with('.') && !device
        && !name.eq_ignore_ascii_case("assets")
        && !name.chars().any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c))
}

fn new_file_path(folder: &Path) -> PathBuf {
    let now = chrono::Local::now();
    let base = now.format("%Y-%m-%d_%H-%M-%S").to_string();
    let mut file = folder.join(format!("{}.md", base));
    let mut i = 2;
    while file.exists() {
        file = folder.join(format!("{}-{}.md", base, i));
        i += 1;
    }
    file
}

pub fn list_pages(store: &Store) -> Value {
    store.ensure_notes_dir();
    let state = store.load_state();
    let mut pages = Vec::new();
    let mut folders = Vec::new();
    walk_notes(&store.notes_dir, true, &mut |path, metadata| {
        if metadata.is_dir() {
            folders.push(json!({
                "path": path.to_string_lossy(),
                "parent": path.parent(),
                "name": path.file_name().unwrap_or_default().to_string_lossy()
            }));
            return;
        }
        let title = page_title(path);
        let date_ms = |date: std::io::Result<SystemTime>| {
            date.ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as u64).unwrap_or(0)
        };
        pages.push(json!({
            "path": path.to_string_lossy(),
            "folder": path.parent(),
            "title": if title.is_empty() { path.file_stem().unwrap_or_default().to_string_lossy().into_owned() } else { title },
            "mtime": date_ms(metadata.modified()),
            "created": date_ms(metadata.created()),
            "tags": crate::search::tags_of(&fs::read_to_string(path).unwrap_or_default())
                .into_iter().take(3).collect::<Vec<String>>()
        }));
    });
    pages.sort_by(|a, b| b["created"].as_u64().cmp(&a["created"].as_u64())
        .then_with(|| b["path"].as_str().cmp(&a["path"].as_str())));
    folders.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    json!({ "pages": pages, "folders": folders, "root": store.notes_dir,
        "current": state.get("file").cloned().unwrap_or(Value::Null) })
}

fn walk_notes(dir: &Path, root: bool, visit: &mut impl FnMut(&PathBuf, &fs::Metadata)) {
    let Ok(entries) = fs::read_dir(dir) else { return; };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(metadata) = fs::symlink_metadata(&path) else { continue; };
        if is_link(&metadata) {
            continue;
        }
        if metadata.is_dir() && !(root && entry.file_name().eq_ignore_ascii_case("assets")) {
            visit(&path, &metadata);
            walk_notes(&path, false, visit);
        } else if metadata.is_file() && path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("md")) {
            visit(&path, &metadata);
        }
    }
}

pub fn read_page(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

/// 删笔记一律走系统回收站，误删还能捞回来
pub fn trash_file(path: &Path) -> bool {
    match trash::delete(path) {
        Ok(_) => true,
        Err(err) => {
            eprintln!("[trash] 移入回收站失败，已跳过删除：{} {}", path.display(), err);
            false
        }
    }
}

/// 保存当前页。loaded_file 记录渲染层真正持有的是哪一页：
/// 只有它和 state.file 一致时，「内容为空」才代表用户清空了这一页；
/// 否则（例如刚启动还没 restore 就 flush）绝不能删文件 —— 那会误删用户的笔记。
pub fn write_current_page(
    store: &Store,
    loaded_file: &Option<String>,
    text: &str,
    caret: i64,
) -> Option<PathBuf> {
    let mut state = store.load_state();
    if text.trim().is_empty() {
        let file = state
            .get("file")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        if let Some(file) = file {
            let is_loaded = loaded_file.as_deref() == Some(file.as_str());
            if is_loaded && safe_page_path(store, &file).is_some_and(|path| trash_file(&path)) {
                set_key(&mut state, "file", Value::Null);
                set_key(&mut state, "caret", json!(0));
                store.save_state(&state);
            }
        }
        return None;
    }

    store.ensure_notes_dir();
    let file = match state.get("file").and_then(Value::as_str) {
        Some(file) if safe_page_path(store, file).is_some() => PathBuf::from(file),
        _ => {
            let folder = state.get("draftFolder").and_then(Value::as_str)
                .and_then(|path| safe_folder_path(store, path));
            new_file_path(folder.as_deref().unwrap_or(&store.notes_dir))
        }
    };
    if fs::read(&file).ok().as_deref() != Some(text.as_bytes()) && fs::write(&file, text).is_err() {
        return None;
    }
    let key = file.to_string_lossy().to_string();
    let mut carets = state.get("carets").cloned().unwrap_or(json!({}));
    if carets.as_object().is_none() {
        carets = json!({});
    }
    set_key(&mut carets, &key, json!(caret.max(0)));
    set_key(&mut state, "carets", carets);
    set_key(&mut state, "file", json!(key));
    set_key(&mut state, "caret", json!(caret.max(0)));
    store.save_state(&state);
    Some(file)
}

/// 遍历文件树中的所有 Markdown 笔记。
pub fn each_note<F: FnMut(&PathBuf, &str, u64)>(store: &Store, mut f: F) {
    store.ensure_notes_dir();
    walk_notes(&store.notes_dir, true, &mut |path, metadata| {
        if metadata.is_file() {
            if let Ok(text) = fs::read_to_string(path) {
                let mtime = metadata.modified().ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as u64).unwrap_or_else(now_ms);
                f(path, &text, mtime);
            }
        }
    });
}

/// 图片落盘：assets/年-月-日_时-分-秒.png
pub fn save_image_bytes(store: &Store, bytes: &[u8], ext: &str) -> Result<String, String> {
    if bytes.is_empty() {
        return Err("空图片".into());
    }
    if bytes.len() > 25 * 1024 * 1024 {
        return Err("超过 25MB".into());
    }
    let assets = store.notes_dir.join("assets");
    fs::create_dir_all(&assets).map_err(|e| e.to_string())?;
    let base = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S").to_string();
    let ext = match ext.to_ascii_lowercase().as_str() {
        "png" => "png",
        "jpg" | "jpeg" => "jpg",
        "gif" => "gif",
        "webp" => "webp",
        "bmp" => "bmp",
        _ => "png",
    };
    let mut file = assets.join(format!("{}.{}", base, ext));
    let mut i = 2;
    while file.exists() {
        file = assets.join(format!("{}-{}.{}", base, i, ext));
        i += 1;
    }
    fs::write(&file, bytes).map_err(|e| e.to_string())?;
    Ok(format!("assets/{}", file.file_name().unwrap().to_string_lossy()))
}
