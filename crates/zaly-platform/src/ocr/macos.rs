//! macOS built-in Apple Vision OCR (`VNRecognizeTextRequest` + `VNImageRequestHandler`),
//! 100% local, zero download, automatic multi-language detection including Vietnamese.

#![allow(unsafe_code)]

use std::ffi::c_void;

use objc2::encode::{Encode, Encoding};
use objc2::rc::autoreleasepool;
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{msg_send, sel};
use zalo_domain::model::{OcrResult, OcrTextLine};

#[link(name = "Vision", kind = "framework")]
unsafe extern "C" {}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

// SAFETY: Field layout matches Apple CoreGraphics `CGPoint` (`{CGPoint=dd}`) on 64-bit macOS.
unsafe impl Encode for CGPoint {
    const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
}

// SAFETY: Field layout matches Apple CoreGraphics `CGSize` (`{CGSize=dd}`) on 64-bit macOS.
unsafe impl Encode for CGSize {
    const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
}

// SAFETY: Field layout matches Apple CoreGraphics `CGRect` (`{CGRect={CGPoint=dd}{CGSize=dd}}`).
unsafe impl Encode for CGRect {
    const ENCODING: Encoding = Encoding::Struct("CGRect", &[CGPoint::ENCODING, CGSize::ENCODING]);
}

unsafe fn nsstring_to_string(obj: *mut AnyObject) -> String {
    if obj.is_null() {
        return String::new();
    }
    // SAFETY: Caller passes an Objective-C `NSString*`; checked via `isKindOfClass:`.
    unsafe {
        let Some(cls) = AnyClass::get(c"NSString") else {
            return String::new();
        };
        let is_str: Bool = msg_send![obj, isKindOfClass: cls];
        if !is_str.as_bool() {
            return String::new();
        }
        let utf8: *const std::ffi::c_char = msg_send![obj, UTF8String];
        if utf8.is_null() {
            return String::new();
        }
        std::ffi::CStr::from_ptr(utf8)
            .to_string_lossy()
            .into_owned()
    }
}

pub(super) fn recognize_image_bytes(image_bytes: &[u8]) -> Result<OcrResult, String> {
    if image_bytes.is_empty() {
        return Ok(OcrResult {
            text: String::new(),
            lines: Vec::new(),
            engine_label: "Apple Vision".to_string(),
        });
    }

    autoreleasepool(|_| {
        let data_cls = AnyClass::get(c"NSData").ok_or("NSData class unavailable")?;
        let dict_cls = AnyClass::get(c"NSDictionary").ok_or("NSDictionary class unavailable")?;
        let array_cls = AnyClass::get(c"NSArray").ok_or("NSArray class unavailable")?;
        let handler_cls =
            AnyClass::get(c"VNImageRequestHandler").ok_or("Apple Vision framework unavailable")?;
        let req_cls =
            AnyClass::get(c"VNRecognizeTextRequest").ok_or("VNRecognizeTextRequest unavailable")?;

        // SAFETY: All Objective-C instances are allocated inside `autoreleasepool`, checked for
        // null, and released cleanly before returning.
        unsafe {
            let ns_data: *mut AnyObject = msg_send![
                data_cls,
                dataWithBytes: image_bytes.as_ptr() as *const c_void,
                length: image_bytes.len()
            ];
            if ns_data.is_null() {
                return Err("failed to wrap image bytes in NSData".to_string());
            }
            let empty_dict: *mut AnyObject = msg_send![dict_cls, dictionary];
            let handler_alloc: *mut AnyObject = msg_send![handler_cls, alloc];
            let handler: *mut AnyObject = msg_send![
                handler_alloc,
                initWithData: ns_data,
                options: empty_dict
            ];
            if handler.is_null() {
                return Err("VNImageRequestHandler initWithData failed".to_string());
            }

            let req_alloc: *mut AnyObject = msg_send![req_cls, alloc];
            let req: *mut AnyObject = msg_send![req_alloc, init];
            if req.is_null() {
                let _: () = msg_send![handler, release];
                return Err("VNRecognizeTextRequest init failed".to_string());
            }

            // VNRequestTextRecognitionLevelAccurate = 0
            let _: () = msg_send![req, setRecognitionLevel: 0isize];
            let _: () = msg_send![req, setUsesLanguageCorrection: Bool::YES];
            let supports_auto: Bool =
                msg_send![req, respondsToSelector: sel!(setAutomaticallyDetectsLanguage:)];
            if supports_auto.as_bool() {
                let _: () = msg_send![req, setAutomaticallyDetectsLanguage: Bool::YES];
            }

            let reqs: *mut AnyObject = msg_send![array_cls, arrayWithObject: req];
            let mut err_ptr: *mut AnyObject = std::ptr::null_mut();
            let ok: Bool = msg_send![handler, performRequests: reqs, error: &mut err_ptr];
            if !ok.as_bool() {
                let msg = if !err_ptr.is_null() {
                    let desc: *mut AnyObject = msg_send![err_ptr, localizedDescription];
                    nsstring_to_string(desc)
                } else {
                    "Apple Vision OCR failed".to_string()
                };
                let _: () = msg_send![req, release];
                let _: () = msg_send![handler, release];
                return Err(msg);
            }

            let results: *mut AnyObject = msg_send![req, results];
            let mut lines = Vec::new();
            if !results.is_null() {
                let count: usize = msg_send![results, count];
                for i in 0..count {
                    let obs: *mut AnyObject = msg_send![results, objectAtIndex: i];
                    if obs.is_null() {
                        continue;
                    }
                    let cands: *mut AnyObject = msg_send![obs, topCandidates: 1usize];
                    if cands.is_null() {
                        continue;
                    }
                    let c_cnt: usize = msg_send![cands, count];
                    if c_cnt == 0 {
                        continue;
                    }
                    let top: *mut AnyObject = msg_send![cands, objectAtIndex: 0usize];
                    if top.is_null() {
                        continue;
                    }
                    let s_obj: *mut AnyObject = msg_send![top, string];
                    let text = nsstring_to_string(s_obj);
                    if text.trim().is_empty() {
                        continue;
                    }
                    let conf: f32 = msg_send![top, confidence];
                    let bb: CGRect = msg_send![obs, boundingBox];
                    // Vision origin is bottom-left; flip Y to top-left normalized coordinates.
                    let x0 = bb.origin.x.clamp(0.0, 1.0) as f32;
                    let y0 = (1.0 - (bb.origin.y + bb.size.height)).clamp(0.0, 1.0) as f32;
                    let x1 = (bb.origin.x + bb.size.width).clamp(0.0, 1.0) as f32;
                    let y1 = (1.0 - bb.origin.y).clamp(0.0, 1.0) as f32;
                    lines.push(OcrTextLine {
                        text,
                        confidence: conf,
                        bbox: [x0, y0, x1, y1],
                    });
                }
            }

            let _: () = msg_send![req, release];
            let _: () = msg_send![handler, release];

            let joined = lines
                .iter()
                .map(|l| l.text.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            Ok(OcrResult {
                text: joined,
                lines,
                engine_label: "Apple Vision".to_string(),
            })
        }
    })
}
