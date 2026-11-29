//! Minimal UI Automation provider: an edit field whose value is the query, plus notifications that
//! announce the selected result. Results are not exposed as separate elements yet.
#![allow(non_upper_case_globals)] // UIA constants are used as match patterns.
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::{E_NOTIMPL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::*;
use windows::core::{BOOL, BSTR, ComObject, ComObjectInterface, IUnknown, Interface, PCWSTR, Result, implement};

#[derive(Default)]
pub struct State {
    pub value: String,
}

#[implement(IRawElementProviderSimple, IValueProvider)]
struct Provider {
    hwnd: isize,
    state: Arc<Mutex<State>>,
}

impl IRawElementProviderSimple_Impl for Provider_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
    }
    fn GetPatternProvider(&self, id: UIA_PATTERN_ID) -> Result<IUnknown> {
        if id == UIA_ValuePatternId {
            ComObjectInterface::<IValueProvider>::as_interface_ref(self).to_owned().cast()
        } else {
            Err(E_NOTIMPL.into())
        }
    }
    fn GetPropertyValue(&self, id: UIA_PROPERTY_ID) -> Result<VARIANT> {
        Ok(match id {
            UIA_ControlTypePropertyId => VARIANT::from(UIA_EditControlTypeId.0),
            UIA_NamePropertyId => VARIANT::from("Vitrine Search"),
            UIA_AutomationIdPropertyId => VARIANT::from("query"),
            UIA_IsKeyboardFocusablePropertyId | UIA_HasKeyboardFocusPropertyId => VARIANT::from(true),
            UIA_IsControlElementPropertyId | UIA_IsContentElementPropertyId => VARIANT::from(true),
            _ => VARIANT::default(),
        })
    }
    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        // SAFETY: plain query for the HWND's host provider.
        unsafe { UiaHostProviderFromHwnd(HWND(self.hwnd as _)) }
    }
}

impl IValueProvider_Impl for Provider_Impl {
    fn SetValue(&self, _: &PCWSTR) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Value(&self) -> Result<BSTR> {
        let g = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(BSTR::from(g.value.as_str()))
    }
    fn IsReadOnly(&self) -> Result<BOOL> {
        Ok(true.into())
    }
}

pub struct A11y {
    pub state: Arc<Mutex<State>>,
    p: IRawElementProviderSimple,
}

impl A11y {
    pub fn new(hwnd: HWND) -> Self {
        let state = Arc::new(Mutex::new(State::default()));
        let p = ComObject::new(Provider { hwnd: hwnd.0 as isize, state: state.clone() }).to_interface();
        Self { state, p }
    }
    /// Answer to WM_GETOBJECT, if it asks for UI Automation.
    pub fn get_object(&self, hwnd: HWND, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        // SAFETY: documented WM_GETOBJECT handling.
        (l.0 as i32 == UiaRootObjectId).then(|| unsafe { UiaReturnRawElementProvider(hwnd, w, l, &self.p) })
    }
    pub fn set_value(&self, v: &str) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).value = v.into();
    }
    pub fn announce(&self, text: &str) {
        // SAFETY: provider alive; raising is skipped when nobody listens.
        unsafe {
            if UiaClientsAreListening().as_bool() {
                let _ = UiaRaiseNotificationEvent(
                    &self.p,
                    NotificationKind_Other,
                    NotificationProcessing_MostRecent,
                    &BSTR::from(text),
                    &BSTR::from("result"),
                );
            }
        }
    }
}
