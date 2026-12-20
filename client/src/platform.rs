//! OS integration: notifications, file picking, opening files.
//! Android goes through Java methods on MainActivity (JNI); desktop uses native tools.
#[allow(unused_imports)]
use std::path::{Path, PathBuf};

// ---------------- Android ----------------
#[cfg(target_os = "android")]
mod imp {
    use super::*;
    use jni::objects::{JObject, JString, JValue};

    fn with_activity<R>(f: impl FnOnce(&mut jni::JNIEnv, &JObject) -> jni::errors::Result<R>) -> Option<R> {
        let ctx = ndk_context::android_context();
        let vm = unsafe { jni::JavaVM::from_raw(ctx.vm().cast()) }.ok()?;
        let mut env = vm.attach_current_thread().ok()?;
        let activity = unsafe { JObject::from_raw(ctx.context().cast()) };
        let r = f(&mut env, &activity);
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
        }
        r.ok()
    }

    pub fn notify(title: &str, text: &str, id: i32, call: bool) {
        with_activity(|env, act| {
            let t = env.new_string(title)?;
            let b = env.new_string(text)?;
            env.call_method(act, "notifyMsg", "(Ljava/lang/String;Ljava/lang/String;IZ)V", &[JValue::from(&t), JValue::from(&b), id.into(), call.into()])?;
            Ok(())
        });
    }

    pub fn cancel(id: i32) {
        with_activity(|env, act| {
            env.call_method(act, "cancelNotify", "(I)V", &[id.into()])?;
            Ok(())
        });
    }

    /// Opens the system picker; result arrives later via `take_picked`.
    pub fn pick_file(images_only: bool) {
        with_activity(|env, act| {
            env.call_method(act, "pickFile", "(Z)V", &[images_only.into()])?;
            Ok(())
        });
    }

    pub fn take_picked() -> Option<PathBuf> {
        with_activity(|env, act| {
            let v = env.call_method(act, "takePicked", "()Ljava/lang/String;", &[])?.l()?;
            if v.is_null() {
                return Ok(None);
            }
            let s: String = env.get_string(&JString::from(v))?.into();
            Ok(Some(PathBuf::from(s)))
        })
        .flatten()
    }

    pub fn open_file(path: &Path, mime: &str) {
        let p = path.to_string_lossy().to_string();
        with_activity(|env, act| {
            let a = env.new_string(p)?;
            let m = env.new_string(mime)?;
            env.call_method(act, "openFile", "(Ljava/lang/String;Ljava/lang/String;)V", &[JValue::from(&a), JValue::from(&m)])?;
            Ok(())
        });
    }

    pub fn cache_dir() -> PathBuf {
        crate::app::data_dir()
    }
}

// ---------------- Desktop ----------------
#[cfg(not(target_os = "android"))]
mod imp {
    use super::*;

    pub fn notify(title: &str, text: &str, _id: i32, _call: bool) {
        #[cfg(windows)]
        {
            let (t, b) = (title.to_string(), text.to_string());
            std::thread::spawn(move || {
                let _ = notify_rust::Notification::new().appname("Kentcord").summary(&t).body(&b).show();
            });
        }
        #[cfg(not(windows))]
        let _ = (title, text);
    }

    pub fn cancel(_id: i32) {}

    pub fn open_file(path: &Path, _mime: &str) {
        #[cfg(windows)]
        let _ = std::process::Command::new("explorer").arg(path).spawn();
        #[cfg(target_os = "macos")]
        let _ = std::process::Command::new("open").arg(path).spawn();
        #[cfg(all(unix, not(target_os = "macos")))]
        let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    }
}

pub use imp::*;
