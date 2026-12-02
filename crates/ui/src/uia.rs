//! UI Automation for custom-drawn windows: one root with a flat set of items. Items are resolved by id on
//! every call, so a stale element reports itself gone instead of describing its successor.
#![allow(non_upper_case_globals)] // UIA constants are used as match patterns.
use std::rc::Rc;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::SAFEARRAY;
use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayPutElement};
use windows::Win32::System::Variant::{VARIANT, VT_I4, VT_UNKNOWN};
use windows::Win32::UI::Accessibility::*;
use windows::core::{BOOL, ComObject, ComObjectInterface, Error, HRESULT, IUnknown, Interface, Result, implement};

pub struct Info {
    pub name: String,
    /// Physical screen pixels.
    pub rect: RECT,
    pub selected: bool,
    pub focused: bool,
    pub offscreen: bool,
    /// One-based position and total.
    pub place: (usize, usize),
    /// Secondary text, e.g. kind and size.
    pub help: String,
    /// A slider's value, 0 to 100; such an item is a slider instead of a button.
    pub range: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Act {
    Invoke,
    Select,
    Add,
    Remove,
    Focus,
}

/// Called on the window's thread. `act` must not block: post a message and return.
pub trait Source {
    fn name(&self) -> String;
    /// A list with selection and keyboard focus, or a toolbar of buttons.
    fn is_list(&self) -> bool;
    fn ids(&self) -> Vec<u64>;
    fn info(&self, id: u64) -> Option<Info>;
    fn at(&self, x: i32, y: i32) -> Option<u64>;
    fn focus(&self) -> Option<u64>;
    fn act(&self, id: u64, a: Act);
    /// A slider (an item with `range`) set to a value, 0 to 100. Must not block either.
    fn set(&self, _id: u64, _value: u8) {}
}

type Src = Rc<dyn Source>;

#[implement(
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    IRawElementProviderFragmentRoot,
    ISelectionProvider
)]
struct Root {
    hwnd: isize,
    src: Src,
}

#[implement(
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    IInvokeProvider,
    ISelectionItemProvider,
    IRangeValueProvider
)]
struct Item {
    hwnd: isize,
    src: Src,
    id: u64,
}

fn gone() -> Error {
    Error::from_hresult(HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32))
}
/// Success with a null interface: "no such element".
fn none<T>() -> Result<T> {
    Err(Error::empty())
}

fn root(hwnd: isize, src: &Src) -> ComObject<Root> {
    ComObject::new(Root { hwnd, src: src.clone() })
}
fn item(hwnd: isize, src: &Src, id: u64) -> IRawElementProviderFragment {
    ComObject::new(Item { hwnd, src: src.clone(), id }).to_interface()
}

fn array_i32(v: &[i32]) -> Result<*mut SAFEARRAY> {
    // SAFETY: ownership passes to the caller, as UIA expects.
    unsafe {
        let a = SafeArrayCreateVector(VT_I4, 0, v.len() as u32);
        for (i, x) in v.iter().enumerate() {
            SafeArrayPutElement(a, &(i as i32), (x as *const i32).cast())?;
        }
        Ok(a)
    }
}

impl IRawElementProviderSimple_Impl for Root_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
    }
    fn GetPatternProvider(&self, id: UIA_PATTERN_ID) -> Result<IUnknown> {
        if id == UIA_SelectionPatternId && self.src.is_list() {
            ComObjectInterface::<ISelectionProvider>::as_interface_ref(self).to_owned().cast()
        } else {
            none()
        }
    }
    fn GetPropertyValue(&self, id: UIA_PROPERTY_ID) -> Result<VARIANT> {
        let list = self.src.is_list();
        Ok(match id {
            UIA_ControlTypePropertyId => {
                VARIANT::from(if list { UIA_ListControlTypeId.0 } else { UIA_ToolBarControlTypeId.0 })
            }
            UIA_NamePropertyId => VARIANT::from(self.src.name().as_str()),
            UIA_AutomationIdPropertyId => VARIANT::from("items"),
            UIA_IsKeyboardFocusablePropertyId => VARIANT::from(list),
            UIA_IsControlElementPropertyId | UIA_IsContentElementPropertyId => VARIANT::from(true),
            _ => VARIANT::default(),
        })
    }
    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        // SAFETY: plain query for the HWND's host provider.
        unsafe { UiaHostProviderFromHwnd(HWND(self.hwnd as _)) }
    }
}

impl IRawElementProviderFragment_Impl for Root_Impl {
    fn Navigate(&self, d: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let ids = self.src.ids();
        let id = match d {
            NavigateDirection_FirstChild => ids.first(),
            NavigateDirection_LastChild => ids.last(),
            _ => None,
        };
        match id {
            Some(id) => Ok(item(self.hwnd, &self.src, *id)),
            None => none(),
        }
    }
    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        // The host window provides it.
        Ok(std::ptr::null_mut())
    }
    fn BoundingRectangle(&self) -> Result<UiaRect> {
        Ok(UiaRect::default())
    }
    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }
    fn SetFocus(&self) -> Result<()> {
        Ok(())
    }
    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(ComObjectInterface::<IRawElementProviderFragmentRoot>::as_interface_ref(self).to_owned())
    }
}

impl IRawElementProviderFragmentRoot_Impl for Root_Impl {
    fn ElementProviderFromPoint(&self, x: f64, y: f64) -> Result<IRawElementProviderFragment> {
        match self.src.at(x as i32, y as i32) {
            Some(id) => Ok(item(self.hwnd, &self.src, id)),
            None => none(),
        }
    }
    fn GetFocus(&self) -> Result<IRawElementProviderFragment> {
        match self.src.focus() {
            Some(id) => Ok(item(self.hwnd, &self.src, id)),
            None => none(),
        }
    }
}

impl ISelectionProvider_Impl for Root_Impl {
    fn GetSelection(&self) -> Result<*mut SAFEARRAY> {
        let sel: Vec<u64> =
            self.src.ids().into_iter().filter(|i| self.src.info(*i).is_some_and(|x| x.selected)).collect();
        // SAFETY: the array takes its own reference to each element.
        unsafe {
            let a = SafeArrayCreateVector(VT_UNKNOWN, 0, sel.len() as u32);
            for (i, id) in sel.iter().enumerate() {
                let u: IUnknown = item(self.hwnd, &self.src, *id).cast()?;
                SafeArrayPutElement(a, &(i as i32), u.as_raw())?;
            }
            Ok(a)
        }
    }
    fn CanSelectMultiple(&self) -> Result<BOOL> {
        Ok(true.into())
    }
    fn IsSelectionRequired(&self) -> Result<BOOL> {
        Ok(false.into())
    }
}

impl Item_Impl {
    fn info(&self) -> Result<Info> {
        self.src.info(self.id).ok_or_else(gone)
    }
}

impl IRawElementProviderSimple_Impl for Item_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
    }
    fn GetPatternProvider(&self, id: UIA_PATTERN_ID) -> Result<IUnknown> {
        match id {
            UIA_RangeValuePatternId if self.info()?.range.is_some() => {
                ComObjectInterface::<IRangeValueProvider>::as_interface_ref(self).to_owned().cast()
            }
            UIA_InvokePatternId if self.info()?.range.is_none() => {
                ComObjectInterface::<IInvokeProvider>::as_interface_ref(self).to_owned().cast()
            }
            UIA_SelectionItemPatternId if self.src.is_list() => {
                ComObjectInterface::<ISelectionItemProvider>::as_interface_ref(self).to_owned().cast()
            }
            _ => none(),
        }
    }
    fn GetPropertyValue(&self, id: UIA_PROPERTY_ID) -> Result<VARIANT> {
        let list = self.src.is_list();
        let i = self.info()?;
        Ok(match id {
            UIA_ControlTypePropertyId => VARIANT::from(if i.range.is_some() {
                UIA_SliderControlTypeId.0
            } else if list {
                UIA_ListItemControlTypeId.0
            } else {
                UIA_ButtonControlTypeId.0
            }),
            UIA_NamePropertyId => VARIANT::from(i.name.as_str()),
            UIA_HelpTextPropertyId => VARIANT::from(i.help.as_str()),
            UIA_PositionInSetPropertyId => VARIANT::from(i.place.0 as i32),
            UIA_SizeOfSetPropertyId => VARIANT::from(i.place.1 as i32),
            UIA_IsOffscreenPropertyId => VARIANT::from(i.offscreen),
            UIA_IsEnabledPropertyId | UIA_IsControlElementPropertyId | UIA_IsContentElementPropertyId => {
                VARIANT::from(true)
            }
            UIA_IsKeyboardFocusablePropertyId => VARIANT::from(list || i.range.is_some()),
            UIA_HasKeyboardFocusPropertyId => VARIANT::from(i.focused),
            _ => VARIANT::default(),
        })
    }
    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        none()
    }
}

impl IRawElementProviderFragment_Impl for Item_Impl {
    fn Navigate(&self, d: NavigateDirection) -> Result<IRawElementProviderFragment> {
        if d == NavigateDirection_Parent {
            return Ok(root(self.hwnd, &self.src).to_interface());
        }
        let ids = self.src.ids();
        let k = ids.iter().position(|i| *i == self.id).ok_or_else(gone)?;
        let to = match d {
            NavigateDirection_NextSibling => ids.get(k + 1),
            NavigateDirection_PreviousSibling => k.checked_sub(1).and_then(|k| ids.get(k)),
            _ => None,
        };
        match to {
            Some(id) => Ok(item(self.hwnd, &self.src, *id)),
            None => none(),
        }
    }
    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        array_i32(&[UiaAppendRuntimeId as i32, self.id as i32, (self.id >> 32) as i32])
    }
    fn BoundingRectangle(&self) -> Result<UiaRect> {
        let r = self.info()?.rect;
        Ok(UiaRect {
            left: r.left as f64,
            top: r.top as f64,
            width: (r.right - r.left) as f64,
            height: (r.bottom - r.top) as f64,
        })
    }
    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }
    fn SetFocus(&self) -> Result<()> {
        self.info()?;
        self.src.act(self.id, Act::Focus);
        Ok(())
    }
    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(root(self.hwnd, &self.src).to_interface())
    }
}

impl IInvokeProvider_Impl for Item_Impl {
    fn Invoke(&self) -> Result<()> {
        self.info()?;
        self.src.act(self.id, Act::Invoke);
        Ok(())
    }
}

impl IRangeValueProvider_Impl for Item_Impl {
    fn SetValue(&self, v: f64) -> Result<()> {
        self.info()?.range.ok_or_else(gone)?;
        if !(0.0..=100.0).contains(&v) {
            return Err(E_INVALIDARG.into());
        }
        self.src.set(self.id, v.round() as u8);
        Ok(())
    }
    fn Value(&self) -> Result<f64> {
        self.info()?.range.ok_or_else(gone)
    }
    fn IsReadOnly(&self) -> Result<BOOL> {
        Ok(false.into())
    }
    fn Maximum(&self) -> Result<f64> {
        Ok(100.0)
    }
    fn Minimum(&self) -> Result<f64> {
        Ok(0.0)
    }
    fn LargeChange(&self) -> Result<f64> {
        Ok(10.0)
    }
    fn SmallChange(&self) -> Result<f64> {
        Ok(2.0)
    }
}

impl ISelectionItemProvider_Impl for Item_Impl {
    fn Select(&self) -> Result<()> {
        self.info()?;
        self.src.act(self.id, Act::Select);
        Ok(())
    }
    fn AddToSelection(&self) -> Result<()> {
        self.info()?;
        self.src.act(self.id, Act::Add);
        Ok(())
    }
    fn RemoveFromSelection(&self) -> Result<()> {
        self.info()?;
        self.src.act(self.id, Act::Remove);
        Ok(())
    }
    fn IsSelected(&self) -> Result<BOOL> {
        Ok(self.info()?.selected.into())
    }
    fn SelectionContainer(&self) -> Result<IRawElementProviderSimple> {
        Ok(root(self.hwnd, &self.src).to_interface())
    }
}

/// The provider of one window.
#[derive(Clone)]
pub struct List {
    hwnd: isize,
    src: Src,
}

impl List {
    pub fn new(hwnd: HWND, src: impl Source + 'static) -> Self {
        Self { hwnd: hwnd.0 as isize, src: Rc::new(src) }
    }
    /// Answer to WM_GETOBJECT, if it asks for UI Automation.
    pub fn get_object(&self, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        if l.0 as i32 != UiaRootObjectId {
            return None;
        }
        let p: IRawElementProviderSimple = root(self.hwnd, &self.src).to_interface();
        // SAFETY: documented WM_GETOBJECT handling.
        Some(unsafe { UiaReturnRawElementProvider(HWND(self.hwnd as _), w, l, &p) })
    }
    /// Announces the focused item. Call without holding the state `Source` reads.
    pub fn focus_changed(&self) {
        // SAFETY: skipped when nobody listens.
        unsafe {
            if UiaClientsAreListening().as_bool()
                && let Some(id) = self.src.focus()
                && let Ok(p) = item(self.hwnd, &self.src, id).cast::<IRawElementProviderSimple>()
            {
                let _ = UiaRaiseAutomationEvent(&p, UIA_AutomationFocusChangedEventId);
            }
        }
    }
    /// The set of items changed.
    pub fn changed(&self) {
        // SAFETY: skipped when nobody listens.
        unsafe {
            if UiaClientsAreListening().as_bool() {
                let p: IRawElementProviderSimple = root(self.hwnd, &self.src).to_interface();
                let _ =
                    UiaRaiseStructureChangedEvent(&p, StructureChangeType_ChildrenInvalidated, std::ptr::null_mut(), 0);
            }
        }
    }
    /// Call from WM_DESTROY.
    pub fn release(hwnd: HWND) {
        // SAFETY: documented way to drop UIA's references to this window.
        unsafe {
            UiaReturnRawElementProvider(hwnd, WPARAM(0), LPARAM(0), None::<&IRawElementProviderSimple>);
        }
    }
}

/// FNV-1a, for ids that survive reordering.
pub fn id_of(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}
