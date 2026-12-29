//! Hands Android's `Context` to the libraries that check certificates and look up servers.

use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JClass, JObject};
use jni::{EnvUnowned, jni_mangle};

/// `Native.start(context)` in Kotlin. Must come before anything else, and only once.
#[jni_mangle("io.github.michaelmassoni.chainmail.Native")]
pub fn start<'a>(mut env: EnvUnowned<'a>, _class: JClass<'a>, context: JObject<'a>) {
    env.with_env(|env| {
        let vm = env.get_java_vm()?;
        let kept = env.new_global_ref(&context)?;
        // SAFETY: both pointers stay valid for the life of the process: there is only one Java VM,
        // and the reference is deliberately never dropped.
        unsafe {
            ndk_context::initialize_android_context(vm.get_raw().cast(), kept.as_raw().cast());
        }
        std::mem::forget(kept);
        rustls_platform_verifier::android::init_with_env(env, context)
    })
    .resolve::<ThrowRuntimeExAndDefault>();
}
