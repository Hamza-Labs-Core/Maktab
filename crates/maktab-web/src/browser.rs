//! Browser-only file capabilities. JS handles never enter the protocol or telemetry.
use crate::files::{
    sanitize_download_name, FileStamp, LocalSource, PickerMode, SaveDestination, SaveOutcome,
};
use crate::locale::sanitize_display_filename;
use crate::session::{InMemorySessionPort, PreparedSave, SaveTicket, SessionSupervisor};
use js_sys::{Array, Function, Object, Promise, Reflect, Uint8Array};
use leptos::prelude::*;
use maktab_protocol::web::{detect_local_format, WebErrorCode, DEFAULT_SESSION_MEMORY_ALLOWANCE};
use std::time::Duration;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{Blob, File};

pub type Supervisor = StoredValue<SessionSupervisor<InMemorySessionPort>, LocalStorage>;
pub const MAX_QUEUE: usize = 128;

fn call(target: &JsValue, name: &str, args: &Array) -> Result<Promise, JsValue> {
    let method = Reflect::get(target, &name.into())?.dyn_into::<Function>()?;
    method.apply(target, args)?.dyn_into()
}

/// Whether the browser lets the page open a file picker now. It does so only for a moment
/// after the user did something.
pub fn may_open_picker() -> bool {
    web_sys::window()
        .and_then(|win| Reflect::get(&win.navigator(), &"userActivation".into()).ok())
        .and_then(|activation| Reflect::get(&activation, &"isActive".into()).ok())
        .and_then(|active| active.as_bool())
        .unwrap_or(false)
}

/// Invoke synchronously during transient user activation, before spawning a future.
pub fn picker(name: &str, suggested: Option<&str>) -> Option<Result<Promise, JsValue>> {
    let win = web_sys::window()?;
    if !win.is_secure_context() {
        return None;
    }
    let method = match Reflect::get(&win, &name.into()) {
        Ok(value) => value.dyn_into::<Function>().ok()?,
        Err(err) => return Some(Err(err)),
    };
    let opts = Object::new();
    let option = if let Some(filename) = suggested {
        Reflect::set(&opts, &"suggestedName".into(), &filename.into())
    } else {
        Reflect::set(&opts, &"multiple".into(), &JsValue::TRUE)
    };
    Some(option.and_then(|_| method.call1(&win, &opts)?.dyn_into()))
}

/// Consume both synchronous exceptions and rejected promises without logging JS values.
pub async fn picker_result(result: Result<Promise, JsValue>) -> Result<JsValue, JsValue> {
    JsFuture::from(result?).await
}

pub fn picker_error(err: &JsValue) -> WebErrorCode {
    let name = Reflect::get(err, &"name".into())
        .ok()
        .and_then(|v| v.as_string());
    match name.as_deref() {
        Some("AbortError") => WebErrorCode::Cancelled,
        Some("SecurityError" | "NotAllowedError") => WebErrorCode::Permission,
        Some("TypeError" | "NotSupportedError") => WebErrorCode::Unsupported,
        _ => WebErrorCode::Conflict,
    }
}

async fn invoke(target: &JsValue, name: &str, args: &Array) -> Result<JsValue, JsValue> {
    JsFuture::from(call(target, name, args)?).await
}

async fn get_file(handle: &JsValue) -> Result<File, JsValue> {
    invoke(handle, "getFile", &Array::new()).await?.dyn_into()
}

#[derive(Clone)]
pub struct Candidate {
    pub file: File,
    pub handle: Option<JsValue>,
    pub mode: PickerMode,
}

/// How long a file is read before the user is told, and can stop it.
const SLOW_READ: Duration = Duration::from_secs(10);

/// The reading of one file. A browser may never come to an end with it, for example when
/// the disk of the file is gone.
#[derive(Clone, Copy)]
pub struct Reading {
    /// The name of a file that is being read for long.
    pub slow: RwSignal<Option<String>>,
    stop: StoredValue<Option<Function>, LocalStorage>,
}

impl Reading {
    pub(super) fn new() -> Self {
        Self {
            slow: RwSignal::new(None),
            stop: StoredValue::new_local(None),
        }
    }

    /// What is read of the file after this is ignored.
    pub fn cancel(self) {
        if let Some(stop) = self.stop.write_value().take() {
            let _ = stop.call0(&JsValue::NULL);
        }
    }

    /// The bytes of `part`, which is `file` or the start of it.
    async fn bytes(self, file: &File, part: &Blob) -> Result<Vec<u8>, WebErrorCode> {
        let mut stop = None;
        let stopped = Promise::new(&mut |done, _| stop = Some(done));
        self.stop.set_value(stop);
        let name = sanitize_display_filename(&file.name());
        let slow = self.slow;
        let timer = set_timeout_with_handle(move || slow.set(Some(name)), SLOW_READ).ok();
        let first = Promise::race(&Array::of2(&part.array_buffer(), &stopped));
        let read = JsFuture::from(first).await;
        if let Some(timer) = timer {
            timer.clear();
        }
        self.stop.set_value(None);
        slow.set(None);
        let read = read.map_err(|_| WebErrorCode::Permission)?;
        if read.is_undefined() {
            return Err(WebErrorCode::Cancelled);
        }
        Ok(Uint8Array::new(&read).to_vec())
    }
}

/// The files that were picked.
#[derive(Default)]
pub struct Picked {
    pub files: Vec<Candidate>,
    /// The names of those beyond what can wait at once.
    pub beyond: Vec<String>,
    /// The names of those the browser does not hand over, for example because they are gone.
    pub unreadable: Vec<String>,
}

pub async fn picked(result: Result<Promise, JsValue>) -> Result<Picked, JsValue> {
    let mut picked = Picked::default();
    for handle in Array::from(&picker_result(result).await?).iter() {
        let name = Reflect::get(&handle, &"name".into())
            .ok()
            .and_then(|name| name.as_string())
            .unwrap_or_default();
        if picked.files.len() >= MAX_QUEUE {
            picked.beyond.push(name);
        } else if let Ok(file) = Candidate::from_handle(handle).await {
            picked.files.push(file);
        } else {
            picked.unreadable.push(name);
        }
    }
    Ok(picked)
}

impl Candidate {
    pub async fn from_handle(handle: JsValue) -> Result<Self, JsValue> {
        Ok(Self {
            file: get_file(&handle).await?,
            handle: Some(handle),
            mode: PickerMode::Fsa,
        })
    }

    pub fn size(&self) -> u64 {
        self.file.size() as u64
    }

    /// Whether both are the same file, if the browser knows. Only a picker gives files that
    /// can be told apart for certain.
    async fn is_same(&self, other: &Self) -> Option<bool> {
        let (own, other) = (self.handle.as_ref()?, other.handle.as_ref()?);
        let same = invoke(own, "isSameEntry", &Array::of1(other)).await;
        same.ok()?.as_bool()
    }

    fn looks_like(&self, other: &Self) -> bool {
        self.size() == other.size() && self.file.last_modified() == other.file.last_modified()
    }

    /// Where this file is in `waiting` already. Of the first `before` of them, one with its
    /// name that can no longer be read is what this file was before it changed, unless the
    /// browser knows that it is another one.
    pub async fn place_in(
        &self,
        waiting: &[Self],
        before: usize,
        reading: Reading,
    ) -> Result<Option<usize>, WebErrorCode> {
        for (index, old) in waiting.iter().enumerate() {
            if old.file.name() != self.file.name() {
                continue;
            }
            let same = self.is_same(old).await;
            if same.unwrap_or_else(|| self.looks_like(old)) {
                return Ok(Some(index));
            }
            if same.is_none() && index < before {
                match old.start(reading).await {
                    Ok(_) => {}
                    Err(WebErrorCode::Cancelled) => return Err(WebErrorCode::Cancelled),
                    Err(_) => return Ok(Some(index)),
                }
            }
        }
        Ok(None)
    }

    async fn start(&self, reading: Reading) -> Result<Vec<u8>, WebErrorCode> {
        let prefix = self
            .file
            .slice_with_f64_and_f64(0.0, 64.0)
            .map_err(|_| WebErrorCode::Permission)?;
        reading.bytes(&self.file, &prefix).await
    }

    pub fn recovery(&self) -> bool {
        let name = self.file.name().to_ascii_lowercase();
        name.starts_with("maktab-recovery") && name.ends_with(".bin")
    }

    pub async fn admit(&self, remaining: u64, reading: Reading) -> Result<(), WebErrorCode> {
        let start = self.start(reading).await?;
        if self.recovery() && self.size() <= remaining && start.first() == Some(&b'{') {
            return Ok(());
        }
        detect_local_format(&self.file.name(), &start, self.size(), remaining)?;
        Ok(())
    }

    /// Called only for the selected entry, after prefix and aggregate admission.
    pub async fn load(&self, reading: Reading) -> Result<LocalSource, WebErrorCode> {
        let file = if self.recovery() {
            invoke(
                &js_sys::global(),
                "maktabRecover",
                &Array::of1(self.file.as_ref()),
            )
            .await
            .map_err(|err| picker_error(&err))?
            .dyn_into::<File>()
            .map_err(|_| WebErrorCode::BadFrame)?
        } else {
            self.file.clone()
        };
        let bytes = reading.bytes(&file, &file).await?;
        LocalSource::from_bytes(
            &file.name(),
            &bytes,
            self.file.last_modified() as u64,
            self.mode,
            self.handle.is_some() && !self.recovery(),
            DEFAULT_SESSION_MEMORY_ALLOWANCE,
        )
    }
}

async fn permission(handle: &JsValue) -> Result<(), SaveOutcome> {
    let denied = SaveOutcome::Failed(WebErrorCode::Permission);
    let options = Object::new();
    Reflect::set(&options, &"mode".into(), &"readwrite".into()).map_err(|_| denied.clone())?;
    for method in ["queryPermission", "requestPermission"] {
        let result = invoke(handle, method, &Array::of1(&options))
            .await
            .map_err(|_| denied.clone())?;
        if result.as_string().as_deref() == Some("granted") {
            return Ok(());
        }
    }
    Err(denied)
}

async fn disk_stamp(handle: &JsValue, expected_size: u64) -> Result<FileStamp, SaveOutcome> {
    let file = get_file(handle)
        .await
        .map_err(|_| SaveOutcome::RedirectedToCopy)?;
    if file.size() as u64 != expected_size {
        return Err(SaveOutcome::RedirectedToCopy);
    }
    let buf = JsFuture::from(file.array_buffer())
        .await
        .map_err(|_| SaveOutcome::RedirectedToCopy)?;
    Ok(FileStamp::from_bytes(
        &Uint8Array::new(&buf).to_vec(),
        file.last_modified() as u64,
    ))
}

async fn write_stream(handle: &JsValue, bytes: &[u8]) -> Result<FileStamp, JsValue> {
    let stream = invoke(handle, "createWritable", &Array::new()).await?;
    let result = async {
        invoke(&stream, "write", &Array::of1(&Uint8Array::from(bytes))).await?;
        invoke(&stream, "close", &Array::new()).await?;
        let file = get_file(handle).await?;
        Ok(FileStamp::from_bytes(bytes, file.last_modified() as u64))
    }
    .await;
    if result.is_err() {
        let _ = invoke(&stream, "abort", &Array::new()).await;
    }
    result
}

async fn commit(
    sup: Supervisor,
    ticket: SaveTicket,
    handle: &JsValue,
    bytes: &[u8],
) -> Result<FileStamp, SaveOutcome> {
    let fresh = match ticket.intent.destination {
        SaveDestination::OverwriteOriginal {
            current_on_disk, ..
        } => {
            permission(handle).await?;
            Some(disk_stamp(handle, current_on_disk.size).await?)
        }
        _ => None,
    };
    sup.read_value().verify_before_write(ticket, fresh)?;
    write_stream(handle, bytes)
        .await
        .map_err(|_| SaveOutcome::Failed(WebErrorCode::Permission))
}

/// Save-as can select the original. Compare identity before choosing the export path.
pub async fn save_to_handle(
    sup: Supervisor,
    handle: JsValue,
    original: JsValue,
    composing: ReadSignal<bool>,
) -> Result<SaveOutcome, SaveOutcome> {
    permission(&handle).await?;
    let same = invoke(&handle, "isSameEntry", &Array::of1(&original))
        .await
        .ok()
        .and_then(|v| v.as_bool())
        .ok_or(SaveOutcome::RedirectedToCopy)?;
    let destination = if same {
        let size = sup
            .read_value()
            .active_source()
            .ok_or(SaveOutcome::Cancelled)?
            .stamp
            .size;
        SaveDestination::OverwriteOriginal {
            current_on_disk: disk_stamp(&handle, size).await?,
            permission_granted: true,
        }
    } else {
        SaveDestination::SaveCopy
    };
    if composing.get_untracked() {
        return Err(SaveOutcome::Cancelled);
    }
    let prepared = sup.write_value().prepare_save(destination);
    match prepared {
        PreparedSave::ReadyToWrite { ticket, bytes } => {
            let outcome = match commit(sup, ticket, &handle, &bytes).await {
                Ok(stamp) => SaveOutcome::Written(stamp),
                Err(outcome) => outcome,
            };
            sup.write_value().complete_save(ticket, outcome.clone());
            Ok(outcome)
        }
        // The supervisor already announced recovery and suspended normal saves.
        PreparedSave::Outcome(outcome @ SaveOutcome::Failed(WebErrorCode::Trap)) => Ok(outcome),
        PreparedSave::Outcome(outcome) => Err(outcome),
        PreparedSave::DownloadOffered { .. } => Err(SaveOutcome::Cancelled),
    }
}

pub fn suggested_name(source: &LocalSource) -> String {
    sanitize_download_name(&source.display_name, source.format)
}

#[derive(Clone, Copy)]
pub struct Downloads {
    urls: StoredValue<Vec<String>, LocalStorage>,
    retry: StoredValue<Option<(Blob, String)>, LocalStorage>,
    pub available: RwSignal<bool>,
}

impl Downloads {
    pub(super) fn new() -> Self {
        let downloads = Self {
            urls: StoredValue::new_local(Vec::new()),
            retry: StoredValue::new_local(None),
            available: RwSignal::new(false),
        };
        on_cleanup(move || downloads.clear());
        downloads
    }

    pub fn clear(self) {
        let _ = self.urls.try_update_value(|urls| {
            for url in urls.drain(..) {
                let _ = web_sys::Url::revoke_object_url(&url);
            }
        });
        let _ = self.retry.try_set_value(None);
        let _ = self.available.try_set(false);
    }

    pub fn offer(self, bytes: &[u8], name: &str, mime: &str) -> Result<(), JsValue> {
        let bag = web_sys::BlobPropertyBag::new();
        bag.set_type(mime);
        let blob = Blob::new_with_u8_array_sequence_and_options(
            &Array::of1(&Uint8Array::from(bytes)),
            &bag,
        )?;
        self.retry.set_value(Some((blob, name.to_owned())));
        self.available.set(true);
        self.click()
    }

    pub fn click(self) -> Result<(), JsValue> {
        let Some((blob, name)) = self.retry.get_value() else {
            return Ok(());
        };
        let anchor = document()
            .create_element("a")?
            .dyn_into::<web_sys::HtmlAnchorElement>()?;
        let url = web_sys::Url::create_object_url_with_blob(&blob)?;
        anchor.set_href(&url);
        anchor.set_download(&name);
        self.urls.write_value().push(url.clone());
        set_timeout(
            move || {
                let _ = self.urls.try_update_value(|urls| {
                    if let Some(index) = urls.iter().position(|u| *u == url) {
                        urls.swap_remove(index);
                        let _ = web_sys::Url::revoke_object_url(&url);
                    }
                });
            },
            Duration::from_secs(60),
        );
        let body = document().body().ok_or(JsValue::NULL)?;
        body.append_child(&anchor)?;
        anchor.click();
        body.remove_child(&anchor)?;
        Ok(())
    }
}
