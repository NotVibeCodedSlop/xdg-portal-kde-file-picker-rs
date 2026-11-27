use std::collections::HashMap;
use std::ffi::OsString;
use std::future::pending;
use std::os::unix::ffi::OsStringExt;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::{oneshot, Mutex};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zbus::{connection, interface, Connection};

const BUS_NAME: &str = "org.freedesktop.impl.portal.desktop.kfile";
const OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";
const HELPER_PATH: &str = "/usr/bin/kfile-helper";

#[derive(Debug, Serialize, Deserialize, Clone)]
struct FilterJson {
    name: String,
    globs: Vec<String>,
    mimes: Vec<String>,
}

#[derive(Debug, Serialize)]
struct HelperRequest {
    operation: &'static str,
    multiple: bool,
    directory: String,
    filters: Vec<FilterJson>,
    current_filter: String,
    current_name: String,
    title: String,
    accept_label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    files: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
struct HelperResponse {
    accepted: bool,
    #[serde(default)]
    uris: Vec<String>,
    #[serde(default)]
    current_filter: Option<FilterJson>,
}

struct PortalRequest {
    cancel_tx: Arc<Mutex<Option<oneshot::Sender<()>>>>,
}

#[interface(name = "org.freedesktop.impl.portal.Request")]
impl PortalRequest {
    #[zbus(name = "Close")]
    async fn close(&self) {
        if let Some(tx) = self.cancel_tx.lock().await.take() {
            let _ = tx.send(());
        }
    }
}

struct FileChooser {
    conn: Connection,
}

fn decode_path_bytes(raw: Vec<u8>) -> String {
    let end = raw
        .iter()
        .rposition(|&b| b != 0)
        .map(|i| i + 1)
        .unwrap_or(0);
    OsString::from_vec(raw[..end].to_vec())
        .to_string_lossy()
        .into_owned()
}

fn opt_bool(opts: &mut HashMap<String, OwnedValue>, key: &str) -> bool {
    opts.remove(key)
        .and_then(|v| bool::try_from(v).ok())
        .unwrap_or(false)
}

fn opt_string(opts: &mut HashMap<String, OwnedValue>, key: &str) -> String {
    opts.remove(key)
        .and_then(|v| String::try_from(v).ok())
        .unwrap_or_default()
}

fn opt_bytes_path(opts: &mut HashMap<String, OwnedValue>, key: &str) -> String {
    opts.remove(key)
        .and_then(|v| Vec::<u8>::try_from(v).ok())
        .map(decode_path_bytes)
        .unwrap_or_default()
}

fn opt_filters(opts: &mut HashMap<String, OwnedValue>) -> Vec<FilterJson> {
    let Some(val) = opts.remove("filters") else {
        return Vec::new();
    };
    let Ok(raw) = Vec::<(String, Vec<(u32, String)>)>::try_from(val) else {
        return Vec::new();
    };

    raw.into_iter()
        .map(|(name, entries)| {
            let mut globs = Vec::new();
            let mut mimes = Vec::new();
            for (kind, pattern) in entries {
                match kind {
                    0 => globs.push(pattern),
                    1 => mimes.push(pattern),
                    _ => {}
                }
            }
            FilterJson { name, globs, mimes }
        })
        .collect()
}

fn opt_current_filter(opts: &mut HashMap<String, OwnedValue>) -> String {
    opts.remove("current_filter")
        .and_then(|v| <(String, Vec<(u32, String)>)>::try_from(v).ok())
        .map(|(name, _)| name)
        .unwrap_or_default()
}

fn normalize_file_uri(uri: &str) -> Option<String> {
    if let Some(rest) = uri.strip_prefix("file://localhost/") {
        return Some(format!("file:///{rest}"));
    }
    if uri.starts_with("file:///") {
        return Some(uri.to_string());
    }
    None
}

async fn run_helper(
    req: HelperRequest,
    mut cancel_rx: oneshot::Receiver<()>,
) -> Result<Option<HelperResponse>, String> {
    let mut child = Command::new(HELPER_PATH)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| format!("failed to spawn {HELPER_PATH}: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        let mut payload = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
        payload.push(b'\n');
        stdin
            .write_all(&payload)
            .await
            .map_err(|e| format!("stdin write failed: {e}"))?;
        let _ = stdin.shutdown().await;
    }

    let stdout_pipe = child.stdout.take();
    let stdout_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(mut out) = stdout_pipe {
            let _ = out.read_to_end(&mut buf).await;
        }
        buf
    });

    let cancelled = tokio::select! {
        res = child.wait() => {
            if let Err(e) = res {
                eprintln!("[xdg-desktop-portal-kfile] wait failed: {e}");
            }
            false
        }
        _ = &mut cancel_rx => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            true
        }
    };

    if cancelled {
        stdout_task.abort();
        return Ok(None);
    }

    let raw_out = stdout_task.await.unwrap_or_default();
    let text = String::from_utf8_lossy(&raw_out);
    let line = text
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| l.starts_with('{') && l.ends_with('}'));

    match line {
        Some(json_line) => serde_json::from_str::<HelperResponse>(json_line)
            .map(Some)
            .map_err(|e| format!("invalid JSON from helper: {e}")),
        None => Err("helper produced no JSON output".to_string()),
    }
}

impl FileChooser {
    async fn execute(
        &self,
        handle: OwnedObjectPath,
        req: HelperRequest,
    ) -> (u32, HashMap<String, OwnedValue>) {
        let (cancel_tx, cancel_rx) = oneshot::channel();
        let req_iface = PortalRequest {
            cancel_tx: Arc::new(Mutex::new(Some(cancel_tx))),
        };

        let _ = self.conn.object_server().at(&handle, req_iface).await;
        let outcome = run_helper(req, cancel_rx).await;
        let _ = self
            .conn
            .object_server()
            .remove::<PortalRequest, _>(&handle)
            .await;

        match outcome {
            Ok(None) => (2, HashMap::new()),
            Err(err) => {
                eprintln!("[xdg-desktop-portal-kfile] {err}");
                (2, HashMap::new())
            }
            Ok(Some(resp)) if !resp.accepted => (1, HashMap::new()),
            Ok(Some(resp)) => {
                let uris: Vec<String> = resp
                    .uris
                    .into_iter()
                    .filter_map(|u| normalize_file_uri(&u))
                    .collect();

                let mut results: HashMap<String, OwnedValue> = HashMap::new();
                if let Ok(v) = OwnedValue::try_from(Value::from(uris)) {
                    results.insert("uris".to_string(), v);
                }

                if let Some(cf) = resp.current_filter {
                    let mut entries: Vec<(u32, String)> = Vec::new();
                    for g in cf.globs {
                        entries.push((0, g));
                    }
                    for m in cf.mimes {
                        entries.push((1, m));
                    }
                    if !cf.name.is_empty() || !entries.is_empty() {
                        if let Ok(v) = OwnedValue::try_from(Value::from((cf.name, entries))) {
                            results.insert("current_filter".to_string(), v);
                        }
                    }
                }

                (0, results)
            }
        }
    }
}

#[interface(name = "org.freedesktop.impl.portal.FileChooser")]
impl FileChooser {
    #[zbus(name = "OpenFile", out_args("response", "results"))]
    async fn open_file(
        &self,
        handle: OwnedObjectPath,
        _app_id: String,
        _parent_window: String,
        title: String,
        mut options: HashMap<String, OwnedValue>,
    ) -> (u32, HashMap<String, OwnedValue>) {
        let multiple = opt_bool(&mut options, "multiple");
        let directory = opt_bool(&mut options, "directory");
        let accept_label = opt_string(&mut options, "accept_label");
        let folder = opt_bytes_path(&mut options, "current_folder");
        let filters = opt_filters(&mut options);
        let current_filter = opt_current_filter(&mut options);

        let req = HelperRequest {
            operation: if directory { "directory" } else { "open" },
            multiple,
            directory: folder,
            filters,
            current_filter,
            current_name: String::new(),
            title,
            accept_label,
            files: None,
        };

        self.execute(handle, req).await
    }

    #[zbus(name = "SaveFile", out_args("response", "results"))]
    async fn save_file(
        &self,
        handle: OwnedObjectPath,
        _app_id: String,
        _parent_window: String,
        title: String,
        mut options: HashMap<String, OwnedValue>,
    ) -> (u32, HashMap<String, OwnedValue>) {
        let accept_label = opt_string(&mut options, "accept_label");
        let mut folder = opt_bytes_path(&mut options, "current_folder");
        let mut current_name = opt_string(&mut options, "current_name");
        let current_file = opt_bytes_path(&mut options, "current_file");

        if !current_file.is_empty() {
            let p = Path::new(&current_file);
            if folder.is_empty() {
                if let Some(parent) = p.parent() {
                    folder = parent.to_string_lossy().into_owned();
                }
            }
            if current_name.is_empty() {
                if let Some(name) = p.file_name() {
                    current_name = name.to_string_lossy().into_owned();
                }
            }
        }

        let filters = opt_filters(&mut options);
        let current_filter = opt_current_filter(&mut options);

        let req = HelperRequest {
            operation: "save",
            multiple: false,
            directory: folder,
            filters,
            current_filter,
            current_name,
            title,
            accept_label,
            files: None,
        };

        self.execute(handle, req).await
    }

    #[zbus(name = "SaveFiles", out_args("response", "results"))]
    async fn save_files(
        &self,
        handle: OwnedObjectPath,
        _app_id: String,
        _parent_window: String,
        title: String,
        mut options: HashMap<String, OwnedValue>,
    ) -> (u32, HashMap<String, OwnedValue>) {
        let files: Vec<String> = options
            .remove("files")
            .and_then(|v| Vec::<Vec<u8>>::try_from(v).ok())
            .unwrap_or_default()
            .into_iter()
            .map(decode_path_bytes)
            .filter(|s| !s.is_empty())
            .collect();

        if files.is_empty() {
            return (2, HashMap::new());
        }

        let accept_label = opt_string(&mut options, "accept_label");
        let folder = opt_bytes_path(&mut options, "current_folder");

        let req = HelperRequest {
            operation: "save_files",
            multiple: false,
            directory: folder,
            filters: Vec::new(),
            current_filter: String::new(),
            current_name: String::new(),
            title,
            accept_label,
            files: Some(files),
        };

        self.execute(handle, req).await
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let conn = connection::Builder::session()?.build().await?;
    let chooser = FileChooser { conn: conn.clone() };
    conn.object_server().at(OBJECT_PATH, chooser).await?;
    conn.request_name(BUS_NAME).await?;

    pending::<()>().await;
    Ok(())
}
