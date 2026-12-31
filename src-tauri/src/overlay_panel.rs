//! 候補ウインドウを、クリックしても Kayoiji が前面にならない NSPanel にする。
//!
//! 普通の NSWindow は、フォーカスを持たない設定でも、クリックするとアプリが前面になる。入力先からフォーカスが外れて、
//! 未確定文字列が確定されてしまう。Tauri は NSPanel を作れないので、作られた NSWindow のクラスを差し替える
//! (Stashling と Flintkey と同じ方法)。

use std::ffi::c_void;
use std::sync::OnceLock;

use objc2::ffi::{class_getInstanceSize, object_setClass};
use objc2::runtime::{AnyClass, AnyObject, Bool, ClassBuilder, Sel};
use objc2::{class, msg_send, sel};

/// `NSWindowStyleMaskNonactivatingPanel`。
const STYLE_NONACTIVATING_PANEL: usize = 1 << 7;

extern "C-unwind" fn never(_: &AnyObject, _: Sel) -> Bool {
    Bool::NO
}

/// キーボードの入力を受け取らない NSPanel。受け取ると、入力メソッド自身への打鍵になって入力が止まる。
fn panel_class() -> &'static AnyClass {
    static CLASS: OnceLock<&'static AnyClass> = OnceLock::new();
    CLASS.get_or_init(|| {
        let mut builder =
            ClassBuilder::new(c"KayoijiCandidatePanel", class!(NSPanel)).expect("the class name is not taken");
        // SAFETY: どちらのメソッドも、引数を取らずに BOOL を返す。
        unsafe {
            builder.add_method(sel!(canBecomeKeyWindow), never as extern "C-unwind" fn(_, _) -> _);
            builder.add_method(sel!(canBecomeMainWindow), never as extern "C-unwind" fn(_, _) -> _);
        }
        builder.register()
    })
}

/// クリックしてもアプリが前面にならないウインドウに変える。変えられなければ、何も変えずに false を返す。
///
/// # Safety
///
/// `ns_window` は生きている NSWindow で、メインスレッドから呼ぶこと。
pub unsafe fn keep_app_inactive(ns_window: *mut c_void) -> bool {
    let window = ns_window.cast::<AnyObject>();
    // `NSWindow` の非公開のメソッド。NSPanel は、この印を初期化の時にだけ付けるので、クラスを差し替えただけでは付かない。
    // 無ければ、クリックでアプリが前面になるので、差し替えない。
    // SAFETY: `respondsToSelector:` は、どの NSObject にもある。
    let supported: Bool = unsafe { msg_send![window, respondsToSelector: sel!(_setPreventsActivation:)] };
    // tao は NSWindow の後ろに自分のデータを足している。NSPanel の方が大きければ、差し替えた後にそこを壊す。
    // SAFETY: どちらも登録済みのクラス。
    let same_layout = unsafe {
        class_getInstanceSize(std::ptr::from_ref(class!(NSPanel)).cast())
            == class_getInstanceSize(std::ptr::from_ref(class!(NSWindow)).cast())
    };
    if !supported.as_bool() || !same_layout {
        return false;
    }
    // SAFETY: 大きさが同じことは上で確かめた。足したクラスはデータを持たない。メソッドの引数は AppKit の宣言のとおり。
    unsafe {
        object_setClass(window.cast(), std::ptr::from_ref(panel_class()).cast());
        let style: usize = msg_send![window, styleMask];
        let _: () = msg_send![window, setStyleMask: style | STYLE_NONACTIVATING_PANEL];
        let _: () = msg_send![window, _setPreventsActivation: Bool::YES];
        // NSPanel は、アプリが前面でなくなると隠れる。入力メソッドはいつも前面ではない。
        let _: () = msg_send![window, setHidesOnDeactivate: Bool::NO];
    }
    true
}
