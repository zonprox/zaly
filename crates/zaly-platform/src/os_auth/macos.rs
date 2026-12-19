//! macOS LocalAuthentication (`LAContext`) Touch ID / password adapter.

#![allow(unsafe_code)]

use std::ptr;
use std::sync::mpsc;

use block2::RcBlock;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{msg_send, sel};
use objc2_foundation::{NSError, NSString};

#[link(name = "LocalAuthentication", kind = "framework")]
unsafe extern "C" {}

/// `LAPolicyDeviceOwnerAuthentication = 2` (Touch ID with macOS account password fallback).
const LA_POLICY_DEVICE_OWNER_AUTH: isize = 2;

/// LocalAuthentication `LAError` cancellation codes (`userCancel = -2`, `systemCancel = -4`,
/// `appCancel = -9`).
fn is_la_cancel_error(code: isize, description: &str) -> bool {
    matches!(code, -2 | -4 | -9) || description.to_ascii_lowercase().contains("cancel")
}

pub fn is_supported() -> bool {
    autoreleasepool(|_| {
        let Some(cls) = AnyClass::get(c"LAContext") else {
            return false;
        };
        // SAFETY: `LAContext` is a standard Apple LocalAuthentication class; `new` returns an
        // owned instance, and `canEvaluatePolicy:error:` takes `NSInteger` and `*mut *mut NSError`.
        unsafe {
            let ctx: Retained<AnyObject> = msg_send![cls, new];
            let mut err: *mut NSError = ptr::null_mut();
            let ok: Bool =
                msg_send![&ctx, canEvaluatePolicy: LA_POLICY_DEVICE_OWNER_AUTH, error: &mut err];
            ok.as_bool()
        }
    })
}

pub async fn authenticate(prompt: &str) -> Result<bool, String> {
    let msg = prompt.to_string();
    // Run all `!Send` Objective-C / `RcBlock` objects strictly inside `spawn_blocking` so zero
    // `!Send` state crosses an `.await` point.
    tokio::task::spawn_blocking(move || authenticate_blocking(&msg))
        .await
        .map_err(|e| format!("macOS authentication worker failed: {e}"))?
}

fn authenticate_blocking(prompt: &str) -> Result<bool, String> {
    autoreleasepool(|_| {
        let Some(cls) = AnyClass::get(c"LAContext") else {
            return Err("macOS LocalAuthentication framework unavailable".to_string());
        };
        let (tx, rx) = mpsc::sync_channel::<Result<bool, String>>(1);
        let tx_cell = std::sync::Mutex::new(Some(tx));

        let reason = NSString::from_str(prompt);
        // SAFETY: `LAContext` is allocated via `+new` and verified with `canEvaluatePolicy:error:`
        // and `respondsToSelector:` before calling `evaluatePolicy:localizedReason:reply:`.
        let ctx: Retained<AnyObject> = unsafe {
            let obj: Retained<AnyObject> = msg_send![cls, new];
            let mut err: *mut NSError = ptr::null_mut();
            let can_eval: Bool =
                msg_send![&obj, canEvaluatePolicy: LA_POLICY_DEVICE_OWNER_AUTH, error: &mut err];
            if !can_eval.as_bool() {
                let msg = if !err.is_null() {
                    (*err).localizedDescription().to_string()
                } else {
                    "Touch ID / device authentication unavailable".to_string()
                };
                return Err(msg);
            }
            let responds: Bool =
                msg_send![&obj, respondsToSelector: sel!(evaluatePolicy:localizedReason:reply:)];
            if !responds.as_bool() {
                return Err("LAContext evaluatePolicy selector unavailable".to_string());
            }
            obj
        };

        let block = RcBlock::new(move |success: Bool, error: *mut NSError| {
            let outcome = if success.as_bool() {
                Ok(true)
            } else if !error.is_null() {
                // SAFETY: `error` is a valid non-null `*mut NSError` provided by
                // LocalAuthentication for the duration of the reply block.
                let (code, msg) =
                    unsafe { ((*error).code(), (*error).localizedDescription().to_string()) };
                if is_la_cancel_error(code, &msg) {
                    Ok(false)
                } else {
                    Err(msg)
                }
            } else {
                Ok(false)
            };
            if let Ok(mut guard) = tx_cell.lock()
                && let Some(sender) = guard.take()
            {
                let _ = sender.send(outcome);
            }
        });

        // SAFETY: `evaluatePolicy:localizedReason:reply:` retains `block` until
        // LocalAuthentication invokes it on an XPC queue; `ctx` and `reason` stay alive until
        // `rx.recv()` finishes.
        unsafe {
            let _: () = msg_send![
                &ctx,
                evaluatePolicy: LA_POLICY_DEVICE_OWNER_AUTH,
                localizedReason: &*reason,
                reply: &*block,
            ];
        }

        let result = rx
            .recv()
            .map_err(|_| "macOS authentication request was dropped".to_string())?;
        drop(ctx);
        result
    })
}
