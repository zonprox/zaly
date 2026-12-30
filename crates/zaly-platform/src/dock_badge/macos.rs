//! macOS Dock unread badge publisher (`NSDockTile.setBadgeLabel`).

#![allow(unsafe_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2_app_kit::NSApplication;
use objc2_foundation::{NSOperationQueue, NSString};

use super::{POLL, should_emit};
use crate::tray::badge_label;

pub fn start(unread: Arc<AtomicI64>) {
    let _ = std::thread::Builder::new()
        .name("dock-badge".into())
        .spawn(move || publisher_loop(unread));
}

fn publisher_loop(unread: Arc<AtomicI64>) {
    let mut last: Option<i64> = None;
    loop {
        let count = unread.load(Ordering::SeqCst).max(0);
        if should_emit(last, count) {
            dispatch_dock_badge(count);
            last = Some(count);
        }
        std::thread::sleep(POLL);
    }
}

fn dispatch_dock_badge(count: i64) {
    let label = badge_label(count);
    let block = RcBlock::new(move || {
        // `NSOperationQueue::mainQueue` executes this block on the AppKit main thread.
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let app = NSApplication::sharedApplication(mtm);
        let tile = app.dockTile();
        if label.is_empty() {
            tile.setBadgeLabel(None);
        } else {
            let ns_lbl = NSString::from_str(&label);
            tile.setBadgeLabel(Some(&ns_lbl));
        }
    });
    let main_queue = NSOperationQueue::mainQueue();
    // SAFETY: `block` captures only an owned `String`, is `Send + Sync`, and `mainQueue`
    // retains the `RcBlock` until execution completes on the main run loop.
    unsafe {
        main_queue.addOperationWithBlock(&block);
    }
}
