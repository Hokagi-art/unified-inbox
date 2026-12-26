//! The emulator leg's way in, and only in a debug build.
//!
//! The leg cannot tap the reaction control: Slint's Android backend publishes no accessibility nodes,
//! so nothing on screen can be found by name. It also cannot write into the app's data directory,
//! because `run-as` refused every attempt in the runs of 25 December 2026. What is left is an
//! explicit intent, which needs no permission and no debuggable package.
//!
//! # Why this is behind `debug_assertions`
//!
//! An exported activity can receive an explicit intent from any app on the device, not only from
//! adb. A release build must not have a path where a stranger's intent opens a screen and the app
//! reports what it did. So the reading code is compiled only in a debug build, and the release arm
//! below returns `false` without looking at anything.

/// What the last intent asked for.
#[cfg(all(target_os = "android", debug_assertions))]
static ASKED: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// The extra the leg passes, and the value it passes.
#[cfg(all(target_os = "android", debug_assertions))]
const TEST_ACTION: &str = "test_action";
#[cfg(all(target_os = "android", debug_assertions))]
const OPEN_PICKER: &str = "open_picker";
#[cfg(all(target_os = "android", debug_assertions))]
const CREATE_ACCOUNT_ACTION: &str = "create_account";
#[cfg(all(target_os = "android", debug_assertions))]
const OPEN_PAIRING_ACTION: &str = "open_pairing";
#[cfg(all(target_os = "android", debug_assertions))]
const JOIN_PAIRING_ACTION: &str = "join_pairing";
/// A scan the emulator cannot perform: the leg passes the string a camera would have decoded.
#[cfg(all(target_os = "android", debug_assertions))]
const SCAN_STUB_ACTION: &str = "scan_stub";
/// Decode a picture the leg pushed to the device.
#[cfg(all(target_os = "android", debug_assertions))]
const DECODE_IMAGE_ACTION: &str = "decode_image";
/// Decode a picture shipped in the app's assets, which needs no storage permission at all.
#[cfg(all(target_os = "android", debug_assertions))]
const DECODE_ASSET_ACTION: &str = "decode_asset";
/// Open the photo picker, which is what the photo button does.
#[cfg(all(target_os = "android", debug_assertions))]
const OPEN_PHOTO_ACTION: &str = "open_photo_picker";
/// Open the camera scanner, which is what the scan button does.
///
/// It exists because the scanner's own library reaches for a class its published POM never declared,
/// and that only shows up when the camera path runs. A release build never reads this.
#[cfg(all(target_os = "android", debug_assertions))]
const OPEN_SCANNER_ACTION: &str = "open_scanner";

/// A create-account request the emulator leg passed in its intent.
///
/// It exists so the leg can drive the real app against a relay running on the build machine without
/// tapping: Slint's Android backend publishes no accessibility nodes, so no field on screen can be
/// found by name. Only a debug build reads it.
#[derive(Clone, Debug)]
pub struct CreateAccountRequest {
    /// The relay base URL, for example `http://10.0.2.2:8787`.
    pub relay_url: String,
    /// The deployment's bootstrap token.
    pub bootstrap_token: String,
    /// Provider channel: whatsapp, messenger, instagram, tiktok or telegram.
    pub channel: String,
    /// The provider's id for the account.
    pub external_id: String,
    /// What the account is called on this device.
    pub display_name: String,
}

#[cfg(all(target_os = "android", debug_assertions))]
static CREATE_ACCOUNT: std::sync::Mutex<Option<CreateAccountRequest>> = std::sync::Mutex::new(None);

/// The create-account request, when the leg asked for one.
#[cfg(all(target_os = "android", debug_assertions))]
pub fn create_account_request() -> Option<CreateAccountRequest> {
    CREATE_ACCOUNT.lock().ok().and_then(|held| held.clone())
}

/// A release build, or a desktop build, never creates an account from an intent.
#[cfg(not(all(target_os = "android", debug_assertions)))]
pub fn create_account_request() -> Option<CreateAccountRequest> {
    None
}

/// Whether the leg asked this device to show a pairing ticket.
#[cfg(all(target_os = "android", debug_assertions))]
static OPEN_PAIRING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The pairing link this device was asked to join with.
#[cfg(all(target_os = "android", debug_assertions))]
static JOIN_LINK: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Whether the leg asked for the pairing screen without minting anything, so the screen's own
/// button can be tapped the way a person taps it.
#[cfg(all(target_os = "android", debug_assertions))]
static OPEN_PAIRING_SCREEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the leg asked for the pairing screen alone.
#[cfg(all(target_os = "android", debug_assertions))]
pub fn open_pairing_screen_requested() -> bool {
    OPEN_PAIRING_SCREEN.load(std::sync::atomic::Ordering::Relaxed)
}

/// A release build, or a desktop build, never opens the pairing screen from an intent.
#[cfg(not(all(target_os = "android", debug_assertions)))]
pub fn open_pairing_screen_requested() -> bool {
    false
}

/// Whether the leg asked for the interface in Arabic, so a screenshot can show the Arabic
/// sentences on a machine whose own locale is English.
#[cfg(all(target_os = "android", debug_assertions))]
static FORCE_RTL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the interface should be Arabic whatever the store says.
#[cfg(all(target_os = "android", debug_assertions))]
pub fn force_rtl() -> bool {
    FORCE_RTL.load(std::sync::atomic::Ordering::Relaxed)
}

/// A release build, or a desktop build, never forces the language.
#[cfg(not(all(target_os = "android", debug_assertions)))]
pub fn force_rtl() -> bool {
    false
}

/// Whether this device should mint a ticket and show the pairing screen.
#[cfg(all(target_os = "android", debug_assertions))]
pub fn open_pairing_requested() -> bool {
    OPEN_PAIRING.load(std::sync::atomic::Ordering::Relaxed)
}

/// A release build, or a desktop build, never shows a pairing screen from an intent.
#[cfg(not(all(target_os = "android", debug_assertions)))]
pub fn open_pairing_requested() -> bool {
    false
}

/// The pairing link this device was told to join with, when the leg passed one.
#[cfg(all(target_os = "android", debug_assertions))]
pub fn join_link() -> Option<String> {
    JOIN_LINK.lock().ok().and_then(|held| held.clone())
}

/// A release build, or a desktop build, never joins from an intent.
#[cfg(not(all(target_os = "android", debug_assertions)))]
pub fn join_link() -> Option<String> {
    None
}

/// The string a scan would have produced, when the leg stubbed one.
#[cfg(all(target_os = "android", debug_assertions))]
static SCAN_STUB: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// The stubbed scan result, when the leg passed one.
///
/// It exists because the emulator has no camera. It is handed to the same Java method the camera's
/// result reaches, so what it proves is the path from Java to Rust to the join, and nothing about
/// decoding a real code.
#[cfg(all(target_os = "android", debug_assertions))]
pub fn scan_stub() -> Option<String> {
    SCAN_STUB.lock().ok().and_then(|held| held.clone())
}

/// A release build, or a desktop build, never stubs a scan.
#[cfg(not(all(target_os = "android", debug_assertions)))]
pub fn scan_stub() -> Option<String> {
    None
}

/// The picture the leg asked to decode, when it passed one.
#[cfg(all(target_os = "android", debug_assertions))]
static DECODE_IMAGE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// The asset name the leg asked to decode, when it passed one.
#[cfg(all(target_os = "android", debug_assertions))]
static DECODE_ASSET: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// The asset the leg asked to decode.
#[cfg(all(target_os = "android", debug_assertions))]
pub fn decode_asset_name() -> Option<String> {
    DECODE_ASSET.lock().ok().and_then(|held| held.clone())
}

/// A release build, or a desktop build, never decodes an asset from an intent.
#[cfg(not(all(target_os = "android", debug_assertions)))]
pub fn decode_asset_name() -> Option<String> {
    None
}

/// The picture path the leg passed, when it passed one.
#[cfg(all(target_os = "android", debug_assertions))]
pub fn decode_image_path() -> Option<String> {
    DECODE_IMAGE.lock().ok().and_then(|held| held.clone())
}

/// A release build, or a desktop build, never decodes a picture from an intent.
#[cfg(not(all(target_os = "android", debug_assertions)))]
pub fn decode_image_path() -> Option<String> {
    None
}

/// Whether the leg asked this device to open the photo picker.
#[cfg(all(target_os = "android", debug_assertions))]
static OPEN_PHOTO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the leg asked this device to open the photo picker.
#[cfg(all(target_os = "android", debug_assertions))]
pub fn open_photo_requested() -> bool {
    OPEN_PHOTO.load(std::sync::atomic::Ordering::Relaxed)
}

/// A release build, or a desktop build, never opens the picker from an intent.
#[cfg(not(all(target_os = "android", debug_assertions)))]
pub fn open_photo_requested() -> bool {
    false
}

/// Whether the leg asked this device to open the camera scanner.
#[cfg(all(target_os = "android", debug_assertions))]
static OPEN_SCANNER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the leg asked this device to open the camera scanner.
#[cfg(all(target_os = "android", debug_assertions))]
pub fn open_scanner_requested() -> bool {
    OPEN_SCANNER.load(std::sync::atomic::Ordering::Relaxed)
}

/// A release build, or a desktop build, never opens the scanner from an intent.
#[cfg(not(all(target_os = "android", debug_assertions)))]
pub fn open_scanner_requested() -> bool {
    false
}

/// Whether the app was started with an intent that asks for the reaction picker to be open.
#[cfg(all(target_os = "android", debug_assertions))]
pub fn open_picker_requested() -> bool {
    ASKED.load(std::sync::atomic::Ordering::Relaxed) == 1
}

/// A release build, or a desktop build, never asks for the picker.
#[cfg(not(all(target_os = "android", debug_assertions)))]
pub fn open_picker_requested() -> bool {
    false
}

/// Read `test_action` from the activity's intent, say what it was, and record it.
///
/// Printing what was actually received is the point: a leg that fails should say which way it
/// failed, not go quiet.
#[cfg(all(target_os = "android", debug_assertions))]
#[allow(unsafe_code)]
pub fn note_intent(app: &slint::android::AndroidApp) {
    let Ok(vm) = (unsafe { jni::JavaVM::from_raw(app.vm_as_ptr() as *mut jni::sys::JavaVM) })
    else {
        eprintln!("probe: no Java VM, so no intent was read");
        return;
    };
    let Ok(mut env) = vm.attach_current_thread() else {
        eprintln!("probe: could not attach to the Java thread, so no intent was read");
        return;
    };
    // SAFETY: the activity outlives this call; the Android runtime owns it.
    let activity =
        unsafe { jni::objects::JObject::from_raw(app.activity_as_ptr() as jni::sys::jobject) };

    let intent = match env
        .call_method(&activity, "getIntent", "()Landroid/content/Intent;", &[])
        .and_then(|value| value.l())
    {
        Ok(intent) => intent,
        Err(error) => {
            eprintln!("probe: the activity has no readable intent: {error}");
            return;
        }
    };

    let key = match env.new_string(TEST_ACTION) {
        Ok(key) => key,
        Err(error) => {
            eprintln!("probe: could not build the extra name: {error}");
            return;
        }
    };

    let value = env.call_method(
        &intent,
        "getStringExtra",
        "(Ljava/lang/String;)Ljava/lang/String;",
        &[(&key).into()],
    );

    match value.and_then(|value| value.l()) {
        Ok(text) if !text.is_null() => {
            let received: String = env
                .get_string(&text.into())
                .map(|s| s.into())
                .unwrap_or_else(|_| "<unreadable>".to_owned());
            eprintln!("probe: intent {TEST_ACTION}={received}");
            if received == OPEN_PICKER {
                ASKED.store(1, std::sync::atomic::Ordering::Relaxed);
            }
            if received == OPEN_PAIRING_ACTION {
                eprintln!("probe: open_pairing requested");
                OPEN_PAIRING.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            if received == OPEN_SCANNER_ACTION {
                eprintln!("probe: open_scanner requested");
                OPEN_SCANNER.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            if received == "open_pairing_screen" {
                eprintln!("probe: open_pairing_screen requested");
                OPEN_PAIRING_SCREEN.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            if extra(&mut env, &intent, "force_rtl").as_deref() == Some("1") {
                eprintln!("probe: force_rtl requested");
                FORCE_RTL.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            if received == OPEN_PHOTO_ACTION {
                eprintln!("probe: open_photo_picker requested");
                OPEN_PHOTO.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            if received == DECODE_ASSET_ACTION {
                match extra(&mut env, &intent, "asset_name") {
                    Some(name) => {
                        eprintln!("probe: decode_asset requested name={name}");
                        if let Ok(mut held) = DECODE_ASSET.lock() {
                            *held = Some(name);
                        }
                    }
                    None => eprintln!("probe: decode_asset needs an asset_name extra"),
                }
            }
            if received == DECODE_IMAGE_ACTION {
                match extra(&mut env, &intent, "image_path") {
                    Some(path) => {
                        eprintln!("probe: decode_image requested path={path}");
                        if let Ok(mut held) = DECODE_IMAGE.lock() {
                            *held = Some(path);
                        }
                    }
                    None => eprintln!("probe: decode_image needs an image_path extra"),
                }
            }
            if received == JOIN_PAIRING_ACTION {
                match extra(&mut env, &intent, "pairing_link") {
                    Some(link) => {
                        // The length is logged because a link cut by the device shell still looks
                        // like a request, and the length is what says it was cut.
                        eprintln!("probe: join_pairing requested link_len={}", link.len());
                        if let Ok(mut held) = JOIN_LINK.lock() {
                            *held = Some(link);
                        }
                    }
                    None => eprintln!("probe: join_pairing needs a pairing_link extra"),
                }
            }
            if received == SCAN_STUB_ACTION {
                match extra(&mut env, &intent, "pairing_link") {
                    Some(link) => {
                        eprintln!("probe: scan_stub requested link_len={}", link.len());
                        if let Ok(mut held) = SCAN_STUB.lock() {
                            *held = Some(link);
                        }
                    }
                    None => eprintln!("probe: scan_stub needs a pairing_link extra"),
                }
            }
            if received == CREATE_ACCOUNT_ACTION {
                match (
                    extra(&mut env, &intent, "relay_url"),
                    extra(&mut env, &intent, "bootstrap_token"),
                    extra(&mut env, &intent, "channel"),
                    extra(&mut env, &intent, "external_id"),
                ) {
                    (Some(relay_url), Some(bootstrap_token), Some(channel), Some(external_id)) => {
                        let display_name = extra(&mut env, &intent, "display_name")
                            .unwrap_or_else(|| format!("{channel} on the emulator"));
                        eprintln!(
                            "probe: create account on {relay_url} for {channel}/{external_id}"
                        );
                        if let Ok(mut held) = CREATE_ACCOUNT.lock() {
                            *held = Some(CreateAccountRequest {
                                relay_url,
                                bootstrap_token,
                                channel,
                                external_id,
                                display_name,
                            });
                        }
                    }
                    _ => eprintln!(
                        "probe: create_account needs relay_url, bootstrap_token, channel and external_id"
                    ),
                }
            }
        }
        Ok(_) => eprintln!("probe: the intent carries no {TEST_ACTION} extra"),
        Err(error) => eprintln!("probe: could not read {TEST_ACTION}: {error}"),
    }
}

/// One string extra from the intent, or `None` when it is missing or unreadable.
#[cfg(all(target_os = "android", debug_assertions))]
fn extra(
    env: &mut jni::JNIEnv<'_>,
    intent: &jni::objects::JObject<'_>,
    name: &str,
) -> Option<String> {
    let key = env.new_string(name).ok()?;
    let value = env
        .call_method(
            intent,
            "getStringExtra",
            "(Ljava/lang/String;)Ljava/lang/String;",
            &[(&key).into()],
        )
        .ok()?
        .l()
        .ok()?;
    if value.is_null() {
        return None;
    }
    env.get_string(&value.into()).ok().map(|text| text.into())
}

/// A release build on Android reads no intent at all.
#[cfg(all(target_os = "android", not(debug_assertions)))]
pub fn note_intent(_app: &slint::android::AndroidApp) {}
