//! What only Android can do, through its Java API (JNI).
//!
//! android-activity stores the Java VM and our activity in `ndk_context`
//! when the app starts; from those we can call any Java method.

use jni::objects::{JObject, JValue};
use jni::{Env, JavaVM, jni_sig, jni_str};

/// Asks Android to show `url`, which opens it in the browser:
/// `activity.startActivity(new Intent(ACTION_VIEW, Uri.parse(url)))`.
pub fn open_url(url: &str) -> jni::errors::Result<()> {
    let ctx = ndk_context::android_context();
    // Safety: android-activity put a valid VM pointer here before
    // `android_main` ran, and it stays valid while the app runs.
    let vm = unsafe { JavaVM::from_raw(ctx.vm().cast()) };
    vm.attach_current_thread(|env| {
        // Safety: a global reference to our activity, kept by
        // android-activity for the whole run.
        let activity = unsafe { JObject::from_raw(env, ctx.context().cast()) };
        let started = view(env, &activity, url);
        // A Java exception (say, no browser installed) is still pending
        // here: clear it, or the next JNI call would fail.
        if started.is_err() && env.exception_check() {
            return env.exception_catch();
        }
        started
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
