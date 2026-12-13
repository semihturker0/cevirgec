//! What only Android can do, through its Java API (JNI).
//!
//! android-activity stores the Java VM and our activity in `ndk_context`
//! when the app starts; from those we can call any Java method. The other
//! way, our `MainActivity` (crates/cevirgec-android/java) calls the native
//! methods in cevirgec-android, which [`deliver`] here.

use std::path::PathBuf;
use std::sync::Mutex;

use jni::objects::{JObject, JValue};
use jni::{Env, JavaVM, jni_sig, jni_str};

/// Something Android handed the app.
pub enum Incoming {
    /// A copy of the file picked in the system picker; `None` if it could
    /// not be read.
    TextFile(Option<PathBuf>),
    /// Text shared from another app ("Share → çevirgeç").
    SharedText { title: String, text: String },
}

type Handler = Box<dyn Fn(Incoming) + Send>;

/// Who takes what arrives, and what arrived before there was anyone: a text
/// shared to the app while it was closed comes before the window exists.
struct Inbox {
    handler: Option<Handler>,
    waiting: Vec<Incoming>,
}

static INBOX: Mutex<Inbox> = Mutex::new(Inbox {
    handler: None,
    waiting: Vec::new(),
});

/// Called from Java's threads.
pub fn deliver(item: Incoming) {
    let mut inbox = INBOX.lock().unwrap_or_else(|e| e.into_inner());
    match &inbox.handler {
        Some(handler) => handler(item),
        None => inbox.waiting.push(item),
    }
}

/// Sets who takes what arrives (from any thread), starting with what waits.
pub fn on_incoming(handler: impl Fn(Incoming) + Send + 'static) {
    let mut inbox = INBOX.lock().unwrap_or_else(|e| e.into_inner());
    for item in inbox.waiting.drain(..) {
        handler(item);
    }
    inbox.handler = Some(Box::new(handler));
}

/// Opens the system file picker. The answer comes later, as
/// [`Incoming::TextFile`] (nothing at all if the user backs out).
pub fn pick_text_file() -> jni::errors::Result<()> {
    with_activity(|env, activity| {
        env.call_method(activity, jni_str!("openTextFile"), jni_sig!("()V"), &[])?;
        Ok(())
    })
}

/// Asks Android to show `url`, which opens it in the browser:
/// `activity.startActivity(new Intent(ACTION_VIEW, Uri.parse(url)))`.
pub fn open_url(url: &str) -> jni::errors::Result<()> {
    with_activity(|env, activity| view(env, activity, url))
}

/// Runs `f` with JNI and our activity.
fn with_activity(
    f: impl FnOnce(&mut Env, &JObject) -> jni::errors::Result<()>,
) -> jni::errors::Result<()> {
    let ctx = ndk_context::android_context();
    // Safety: android-activity put a valid VM pointer here before
    // `android_main` ran, and it stays valid while the app runs.
    let vm = unsafe { JavaVM::from_raw(ctx.vm().cast()) };
    vm.attach_current_thread(|env| {
        // Safety: a global reference to our activity, kept by
        // android-activity for the whole run.
        let activity = unsafe { JObject::from_raw(env, ctx.context().cast()) };
        let done = f(env, &activity);
        // A Java exception (say, no browser installed) is still pending
        // here: clear it, or the next JNI call would fail.
        if done.is_err() && env.exception_check() {
            return env.exception_catch();
        }
        done
    })
}

fn view(env: &mut Env, activity: &JObject, url: &str) -> jni::errors::Result<()> {
    let url = env.new_string(url)?;
    let uri = env
        .call_static_method(
            jni_str!("android/net/Uri"),
            jni_str!("parse"),
            jni_sig!("(Ljava/lang/String;)Landroid/net/Uri;"),
            &[JValue::Object(&url)],
        )?
        .l()?;
    let action = env.new_string("android.intent.action.VIEW")?;
    let intent = env.new_object(
        jni_str!("android/content/Intent"),
        jni_sig!("(Ljava/lang/String;Landroid/net/Uri;)V"),
        &[JValue::Object(&action), JValue::Object(&uri)],
    )?;
    env.call_method(
        activity,
        jni_str!("startActivity"),
        jni_sig!("(Landroid/content/Intent;)V"),
        &[JValue::Object(&intent)],
    )?;
    Ok(())
}
