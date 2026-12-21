//! Only this module knows the undocumented COM layouts. QueryService must accept
//! an exact IID before we call its vtable; never cast an unknown OS interface.
use super::{profiles::PROFILES, registry};
use std::{ffi::c_void, marker::PhantomData, rc::Rc};
use windows_sys::{
    core::GUID,
    Win32::{
        Foundation::{FreeLibrary, HMODULE, HWND},
        System::{
            Com::*,
            LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW},
            Registry::HKEY_CURRENT_USER,
        },
        UI::WindowsAndMessaging::{GetAncestor, GA_ROOTOWNER},
    },
};
const IID_APPLICATION_VIEW_COLLECTION: u128 = 0x1841c6d74f9d42c0af418747538f10e5;
const GET_VIEW_FOR_HWND_SLOT: usize = 6;
const CLSID_VIRTUAL_DESKTOP_PINNED_APPS: u128 = 0xb5a399e71c8746b888e9fc5747b171bd;
const IID_VIRTUAL_DESKTOP_PINNED_APPS: u128 = 0x4ce815831e4c4632a62107a53543148f;
const IS_VIEW_PINNED_SLOT: usize = 6;
const PIN_VIEW_SLOT: usize = 7;
const UNPIN_VIEW_SLOT: usize = 8;
type Ptr = *mut c_void;
pub struct Profile {
    pub name: &'static str,
    pub manager: GUID,
    pub desktop: GUID,
    pub monitor: bool,
    pub extra_current: bool,
    pub move_view: usize,
    pub create_slot: usize,
    pub create_monitor: bool,
    pub remove_slot: usize,
    pub rename_slot: Option<usize>,
    pub wallpaper_slot: Option<usize>,
}
struct Com(Ptr, PhantomData<Rc<()>>);
impl Com {
    fn new(p: Ptr) -> Result<Self, String> {
        if p.is_null() {
            Err(crate::i18n::text("com-returned-a-null-interface").into())
        } else {
            Ok(Self(p, PhantomData))
        }
    }
    unsafe fn slot(&self, n: usize) -> Ptr {
        *(*(self.0 as *const *const Ptr)).add(n)
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        unsafe {
            let f: unsafe extern "system" fn(Ptr) -> u32 = std::mem::transmute(self.slot(2));
            f(self.0);
        }
    }
}
struct HString {
    module: HMODULE,
    owned_module: bool,
    raw: Ptr,
    delete: unsafe extern "system" fn(Ptr) -> i32,
}
impl HString {
    fn new(text: &str) -> Result<Self, String> {
        unsafe {
            let name = super::wide("combase.dll");
            let mut module = GetModuleHandleW(name.as_ptr());
            let mut owned_module = false;
            if module.is_null() {
                module = LoadLibraryW(name.as_ptr());
                owned_module = !module.is_null();
            }
            if module.is_null() {
                return Err(std::io::Error::last_os_error().to_string());
            }
            let create_proc = GetProcAddress(module, c"WindowsCreateString".as_ptr().cast());
            let delete_proc = GetProcAddress(module, c"WindowsDeleteString".as_ptr().cast());
            let (Some(create_proc), Some(delete_proc)) = (create_proc, delete_proc) else {
                if owned_module {
                    FreeLibrary(module);
                }
                return Err(crate::i18n::text("desktop-operation-unsupported").into());
            };
            let create: unsafe extern "system" fn(*const u16, u32, *mut Ptr) -> i32 =
                std::mem::transmute(create_proc);
            let delete: unsafe extern "system" fn(Ptr) -> i32 = std::mem::transmute(delete_proc);
            let utf16: Vec<u16> = text.encode_utf16().collect();
            let mut raw = std::ptr::null_mut();
            let hr = create(utf16.as_ptr(), utf16.len() as u32, &mut raw);
            if hr < 0 {
                if owned_module {
                    FreeLibrary(module);
                }
                return Err(format!("WindowsCreateString HRESULT 0x{:08X}", hr as u32));
            }
            Ok(Self {
                module,
                owned_module,
                raw,
                delete,
            })
        }
    }
}
impl Drop for HString {
    fn drop(&mut self) {
        unsafe {
            if !self.raw.is_null() {
                (self.delete)(self.raw);
            }
            if self.owned_module && !self.module.is_null() {
                FreeLibrary(self.module);
            }
        }
    }
}
fn guid_to_u128(id: GUID) -> u128 {
    ((id.data1 as u128) << 96)
        | ((id.data2 as u128) << 80)
        | ((id.data3 as u128) << 64)
        | u64::from_be_bytes(id.data4) as u128
}
pub fn normalize_desktop_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(crate::i18n::text("desktop-name-empty").into());
    }
    if trimmed.chars().any(char::is_control) {
        return Err(crate::i18n::text("desktop-name-invalid-chars").into());
    }
    if trimmed.chars().count() > 128 {
        return Err(crate::i18n::text("desktop-name-too-long").into());
    }
    Ok(trimmed.to_string())
}
fn check(hr: i32) -> Result<(), String> {
    if hr < 0 {
        Err(format!("VirtualDesktopAPI HRESULT 0x{:08X}", hr as u32))
    } else {
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Desktop {
    pub id: u128,
    pub name: String,
}
fn desktop_registry_key(id: u128) -> String {
    let hex = format!("{id:032x}");
    format!(
        "{}\\Desktops\\{{{}-{}-{}-{}-{}}}",
        registry::DESKTOPS,
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}
pub type RawDesktopEntry = (String, Option<String>);
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub desktops: Vec<Desktop>,
    pub current: usize,
}
impl Snapshot {
    pub fn active(&self) -> &Desktop {
        &self.desktops[self.current]
    }
}
pub struct DesktopManager {
    manager: Com,
    public: Option<Com>,
    views: Option<Com>,
    pinned: Option<Com>,
    profile: &'static Profile,
}
impl DesktopManager {
    pub fn connect() -> Result<Self, String> {
        unsafe {
            let mut shell = std::ptr::null_mut();
            check(CoCreateInstance(
                &GUID::from_u128(0xc2f03a3321f547fab4bb156362a2f239),
                std::ptr::null_mut(),
                CLSCTX_LOCAL_SERVER,
                &GUID::from_u128(0x6d5140c1743611ce803400aa006009fa),
                &mut shell,
            ))?;
            let shell = Com::new(shell)?;
            let query: unsafe extern "system" fn(Ptr, *const GUID, *const GUID, *mut Ptr) -> i32 =
                std::mem::transmute(shell.slot(3));
            let build = registry::string(
                windows_sys::Win32::System::Registry::HKEY_LOCAL_MACHINE,
                r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
                "CurrentBuildNumber",
            )
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
            for profile in PROFILES.iter().rev() {
                // 21H2 and 22H2 reuse an IID despite inserting a vtable slot.
                if profile.name == "VirtualDesktopWin11_21H2" && build >= 22621 {
                    continue;
                }
                if profile.name == "VirtualDesktopWin11_22H2" && build < 22621 {
                    continue;
                }
                let mut manager = std::ptr::null_mut();
                if query(
                    shell.0,
                    &GUID::from_u128(0xc5e0cdca7b6e41b29fc4d93975cc467b),
                    &profile.manager,
                    &mut manager,
                ) >= 0
                {
                    let mut result = Self {
                        manager: Com::new(manager)?,
                        public: None,
                        views: None,
                        pinned: None,
                        profile,
                    };
                    if result.snapshot().is_ok() {
                        let mut public = std::ptr::null_mut();
                        if CoCreateInstance(
                            &GUID::from_u128(0xaa5090865ca94c258f95589d3c07b48a),
                            std::ptr::null_mut(),
                            CLSCTX_INPROC_SERVER,
                            &GUID::from_u128(0xa5cd92ff29be454c8d04d82879fb3f1b),
                            &mut public,
                        ) >= 0
                        {
                            result.public = Com::new(public).ok();
                        }
                        let mut views = std::ptr::null_mut();
                        let views_iid = GUID::from_u128(IID_APPLICATION_VIEW_COLLECTION);
                        if query(shell.0, &views_iid, &views_iid, &mut views) >= 0 {
                            result.views = Com::new(views).ok();
                        } else {
                            super::log(
                                "IApplicationViewCollection unavailable; moving windows disabled",
                            );
                        }
                        let mut pinned = std::ptr::null_mut();
                        let pinned_clsid = GUID::from_u128(CLSID_VIRTUAL_DESKTOP_PINNED_APPS);
                        let pinned_iid = GUID::from_u128(IID_VIRTUAL_DESKTOP_PINNED_APPS);
                        let mut hr = query(shell.0, &pinned_clsid, &pinned_iid, &mut pinned);
                        if hr < 0 || pinned.is_null() {
                            pinned = std::ptr::null_mut();
                            hr = query(shell.0, &pinned_iid, &pinned_iid, &mut pinned);
                        }
                        if hr >= 0 && !pinned.is_null() {
                            result.pinned = Com::new(pinned).ok();
                        } else {
                            super::log(
                                "IVirtualDesktopPinnedApps unavailable; pinning windows disabled",
                            );
                        }
                        super::log(&format!(
                            "Connected to the virtual desktop interface ({})",
                            profile.name
                        ));
                        return Ok(result);
                    }
                }
            }
            Err(crate::i18n::text(
                "this-windows-build-exposes-no-supported-virtual-desktop-interface-see-ap",
            )
            .into())
        }
    }
    /// Published IVirtualDesktopManager API: attribute a foreground event to the
    /// window's actual desktop, even when delivery races with a desktop switch.
    pub fn window_desktop(&self, hwnd: HWND) -> Result<u128, String> {
        let public = self
            .public
            .as_ref()
            .ok_or(crate::i18n::text("window-desktop-api-unavailable"))?;
        unsafe {
            let mut id = GUID::from_u128(0);
            let f: unsafe extern "system" fn(Ptr, HWND, *mut GUID) -> i32 =
                std::mem::transmute(public.slot(4));
            check(f(public.0, hwnd, &mut id))?;
            Ok(guid_to_u128(id))
        }
    }
    pub fn profile(&self) -> &str {
        self.profile.name
    }
    fn current(&self) -> Result<Com, String> {
        unsafe {
            let mut out = std::ptr::null_mut();
            let hr = if self.profile.monitor {
                let f: unsafe extern "system" fn(Ptr, Ptr, *mut Ptr) -> i32 =
                    std::mem::transmute(self.manager.slot(6));
                f(self.manager.0, std::ptr::null_mut(), &mut out)
            } else {
                let f: unsafe extern "system" fn(Ptr, *mut Ptr) -> i32 =
                    std::mem::transmute(self.manager.slot(6));
                f(self.manager.0, &mut out)
            };
            check(hr)?;
            Com::new(out)
        }
    }
    fn desktops(&self) -> Result<Vec<Com>, String> {
        unsafe {
            let mut out = std::ptr::null_mut();
            let slot = 7 + usize::from(self.profile.extra_current);
            let hr = if self.profile.monitor {
                let f: unsafe extern "system" fn(Ptr, Ptr, *mut Ptr) -> i32 =
                    std::mem::transmute(self.manager.slot(slot));
                f(self.manager.0, std::ptr::null_mut(), &mut out)
            } else {
                let f: unsafe extern "system" fn(Ptr, *mut Ptr) -> i32 =
                    std::mem::transmute(self.manager.slot(slot));
                f(self.manager.0, &mut out)
            };
            check(hr)?;
            let array = Com::new(out)?;
            let count: unsafe extern "system" fn(Ptr, *mut u32) -> i32 =
                std::mem::transmute(array.slot(3));
            let get: unsafe extern "system" fn(Ptr, u32, *const GUID, *mut Ptr) -> i32 =
                std::mem::transmute(array.slot(4));
            let mut n = 0;
            check(count(array.0, &mut n))?;
            if n == 0 || n > 4096 {
                return Err(crate::i18n::text("invalid-virtual-desktop-count").into());
            }
            let mut result = Vec::with_capacity(n as usize);
            for i in 0..n {
                let mut p = std::ptr::null_mut();
                check(get(array.0, i, &self.profile.desktop, &mut p))?;
                result.push(Com::new(p)?);
            }
            Ok(result)
        }
    }
    fn id(desktop: &Com) -> Result<u128, String> {
        unsafe {
            let mut id = GUID::from_u128(0);
            let f: unsafe extern "system" fn(Ptr, *mut GUID) -> i32 =
                std::mem::transmute(desktop.slot(4));
            check(f(desktop.0, &mut id))?;
            Ok(guid_to_u128(id))
        }
    }
    pub fn snapshot(&self) -> Result<Snapshot, String> {
        let id = Self::id(&self.current()?)?;
        let mut desktops = Vec::new();
        for (i, d) in self.desktops()?.iter().enumerate() {
            let id = Self::id(d)?;
            let key = desktop_registry_key(id);
            let name = registry::string(HKEY_CURRENT_USER, &key, "Name")
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    crate::i18n::format("desktop-number-label", &[("number", (i + 1).into())])
                });
            desktops.push(Desktop { id, name });
        }
        let current = desktops
            .iter()
            .position(|d| d.id == id)
            .ok_or(crate::i18n::text(
                "current-desktop-changed-during-enumeration",
            ))?;
        Ok(Snapshot { desktops, current })
    }
    pub fn raw_desktops(&self) -> Result<(Vec<RawDesktopEntry>, usize), String> {
        let current_id = Self::id(&self.current()?)?;
        let mut entries = Vec::new();
        let mut current = None;
        for (i, d) in self.desktops()?.iter().enumerate() {
            let id = Self::id(d)?;
            if id == current_id {
                current = Some(i);
            }
            let key = desktop_registry_key(id);
            let name = registry::string(HKEY_CURRENT_USER, &key, "Name").unwrap_or_default();
            let wallpaper =
                registry::string(HKEY_CURRENT_USER, &key, "Wallpaper").filter(|s| !s.is_empty());
            entries.push((name, wallpaper));
        }
        let current = current.ok_or(crate::i18n::text(
            "current-desktop-changed-during-enumeration",
        ))?;
        Ok((entries, current))
    }
    pub fn switch(&self, index: usize) -> Result<(), String> {
        let desktops = self.desktops()?;
        let d = desktops
            .get(index)
            .ok_or(crate::i18n::text("desktop-number-is-out-of-range"))?;
        unsafe {
            let slot = 9 + usize::from(self.profile.extra_current);
            let hr = if self.profile.monitor {
                let f: unsafe extern "system" fn(Ptr, Ptr, Ptr) -> i32 =
                    std::mem::transmute(self.manager.slot(slot));
                f(self.manager.0, std::ptr::null_mut(), d.0)
            } else {
                let f: unsafe extern "system" fn(Ptr, Ptr) -> i32 =
                    std::mem::transmute(self.manager.slot(slot));
                f(self.manager.0, d.0)
            };
            check(hr)
        }
    }
    fn view_for_hwnd(&self, hwnd: HWND) -> Result<Com, String> {
        let views = self
            .views
            .as_ref()
            .ok_or(crate::i18n::text("desktop-operation-unsupported"))?;
        unsafe {
            let get_view: unsafe extern "system" fn(Ptr, HWND, *mut Ptr) -> i32 =
                std::mem::transmute(views.slot(GET_VIEW_FOR_HWND_SLOT));
            let mut view = std::ptr::null_mut();
            let mut hr = get_view(views.0, hwnd, &mut view);
            if hr < 0 || view.is_null() {
                let root = GetAncestor(hwnd, GA_ROOTOWNER);
                if !root.is_null() && root != hwnd {
                    view = std::ptr::null_mut();
                    hr = get_view(views.0, root, &mut view);
                }
            }
            check(hr)?;
            Com::new(view)
        }
    }
    pub fn move_window_to_desktop(&self, hwnd: HWND, index: usize) -> Result<(), String> {
        let view = self.view_for_hwnd(hwnd)?;
        let desktops = self.desktops()?;
        let target = desktops
            .get(index)
            .ok_or(crate::i18n::text("desktop-number-is-out-of-range"))?;
        unsafe {
            let move_view: unsafe extern "system" fn(Ptr, Ptr, Ptr) -> i32 =
                std::mem::transmute(self.manager.slot(self.profile.move_view));
            check(move_view(self.manager.0, view.0, target.0))
        }
    }
    pub fn can_pin(&self) -> bool {
        self.views.is_some() && self.pinned.is_some()
    }
    pub fn is_window_pinned(&self, hwnd: HWND) -> Result<bool, String> {
        let pinned = self
            .pinned
            .as_ref()
            .ok_or(crate::i18n::text("desktop-operation-unsupported"))?;
        let view = self.view_for_hwnd(hwnd)?;
        unsafe {
            let f: unsafe extern "system" fn(Ptr, Ptr, *mut i32) -> i32 =
                std::mem::transmute(pinned.slot(IS_VIEW_PINNED_SLOT));
            let mut flag = 0i32;
            check(f(pinned.0, view.0, &mut flag))?;
            Ok(flag != 0)
        }
    }
    pub fn toggle_window_pin(&self, hwnd: HWND) -> Result<bool, String> {
        let pinned = self
            .pinned
            .as_ref()
            .ok_or(crate::i18n::text("desktop-operation-unsupported"))?;
        let view = self.view_for_hwnd(hwnd)?;
        unsafe {
            let is_pinned: unsafe extern "system" fn(Ptr, Ptr, *mut i32) -> i32 =
                std::mem::transmute(pinned.slot(IS_VIEW_PINNED_SLOT));
            let mut flag = 0i32;
            check(is_pinned(pinned.0, view.0, &mut flag))?;
            if flag != 0 {
                let unpin: unsafe extern "system" fn(Ptr, Ptr) -> i32 =
                    std::mem::transmute(pinned.slot(UNPIN_VIEW_SLOT));
                check(unpin(pinned.0, view.0))?;
                Ok(false)
            } else {
                let pin: unsafe extern "system" fn(Ptr, Ptr) -> i32 =
                    std::mem::transmute(pinned.slot(PIN_VIEW_SLOT));
                check(pin(pinned.0, view.0))?;
                Ok(true)
            }
        }
    }
    pub fn create_desktop(&self) -> Result<u128, String> {
        unsafe {
            let mut out = std::ptr::null_mut();
            let hr = if self.profile.create_monitor {
                let f: unsafe extern "system" fn(Ptr, Ptr, *mut Ptr) -> i32 =
                    std::mem::transmute(self.manager.slot(self.profile.create_slot));
                f(self.manager.0, std::ptr::null_mut(), &mut out)
            } else {
                let f: unsafe extern "system" fn(Ptr, *mut Ptr) -> i32 =
                    std::mem::transmute(self.manager.slot(self.profile.create_slot));
                f(self.manager.0, &mut out)
            };
            check(hr)?;
            let created = Com::new(out)?;
            Self::id(&created)
        }
    }
    pub fn can_rename(&self) -> bool {
        self.profile.rename_slot.is_some()
    }
    pub fn rename_desktop(&self, index: usize, name: &str) -> Result<(), String> {
        let slot = self
            .profile
            .rename_slot
            .ok_or(crate::i18n::text("desktop-operation-unsupported"))?;
        let normalized = normalize_desktop_name(name)?;
        let desktops = self.desktops()?;
        let desktop = desktops
            .get(index)
            .ok_or(crate::i18n::text("desktop-number-is-out-of-range"))?;
        let hstring = HString::new(&normalized)?;
        unsafe {
            let f: unsafe extern "system" fn(Ptr, Ptr, Ptr) -> i32 =
                std::mem::transmute(self.manager.slot(slot));
            check(f(self.manager.0, desktop.0, hstring.raw))
        }
    }
    pub fn set_desktop_name_or_default(&self, index: usize, name: &str) -> Result<(), String> {
        if !name.trim().is_empty() {
            return self.rename_desktop(index, name);
        }
        let slot = self
            .profile
            .rename_slot
            .ok_or(crate::i18n::text("desktop-operation-unsupported"))?;
        let desktops = self.desktops()?;
        let desktop = desktops
            .get(index)
            .ok_or(crate::i18n::text("desktop-number-is-out-of-range"))?;
        let key = desktop_registry_key(Self::id(desktop)?);
        let existing = registry::string(HKEY_CURRENT_USER, &key, "Name").unwrap_or_default();
        if existing.is_empty() {
            return Ok(());
        }
        unsafe {
            // A null HSTRING represents the empty string in WinRT ABI and clears the name.
            let f: unsafe extern "system" fn(Ptr, Ptr, Ptr) -> i32 =
                std::mem::transmute(self.manager.slot(slot));
            check(f(self.manager.0, desktop.0, std::ptr::null_mut()))
        }
    }
    pub fn can_set_wallpaper(&self) -> bool {
        self.profile.wallpaper_slot.is_some()
    }
    pub fn set_desktop_wallpaper(&self, index: usize, path: &str) -> Result<(), String> {
        let slot = self
            .profile
            .wallpaper_slot
            .ok_or(crate::i18n::text("desktop-operation-unsupported"))?;
        let desktops = self.desktops()?;
        let desktop = desktops
            .get(index)
            .ok_or(crate::i18n::text("desktop-number-is-out-of-range"))?;
        let hstring = HString::new(path)?;
        unsafe {
            let f: unsafe extern "system" fn(Ptr, Ptr, Ptr) -> i32 =
                std::mem::transmute(self.manager.slot(slot));
            check(f(self.manager.0, desktop.0, hstring.raw))
        }
    }
    pub fn remove_desktop(&self, index: usize) -> Result<(), String> {
        let desktops = self.desktops()?;
        if desktops.len() <= 1 {
            return Err(crate::i18n::text("cannot-remove-last-desktop").into());
        }
        let desktop = desktops
            .get(index)
            .ok_or(crate::i18n::text("desktop-number-is-out-of-range"))?;
        let fallback_index = if index > 0 { index - 1 } else { 1 };
        let fallback = &desktops[fallback_index];
        unsafe {
            let f: unsafe extern "system" fn(Ptr, Ptr, Ptr) -> i32 =
                std::mem::transmute(self.manager.slot(self.profile.remove_slot));
            check(f(self.manager.0, desktop.0, fallback.0))
        }
    }
}
#[derive(Default)]
pub struct History {
    visits: Vec<u128>,
}
impl History {
    pub fn record(&mut self, s: &Snapshot) {
        self.visits
            .retain(|id| s.desktops.iter().any(|d| d.id == *id));
        let id = s.active().id;
        if self.visits.last() != Some(&id) {
            self.visits.push(id);
        }
        if self.visits.len() > 20 {
            self.visits.remove(0);
        }
    }
    pub fn previous(&self, s: &Snapshot) -> Option<usize> {
        self.visits
            .iter()
            .rev()
            .find(|id| **id != s.active().id)
            .and_then(|id| s.desktops.iter().position(|d| d.id == *id))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn normalize_desktop_name_trims_and_validates() {
        assert_eq!(normalize_desktop_name("  Work  ").unwrap(), "Work");
        assert!(normalize_desktop_name("").is_err());
        assert!(normalize_desktop_name("   \t ").is_err());
        assert!(normalize_desktop_name("line1\nline2").is_err());
        assert!(normalize_desktop_name(&"a".repeat(128)).is_ok());
        assert!(normalize_desktop_name(&"a".repeat(129)).is_err());
    }
    #[test]
    fn profiles_have_valid_vtable_slots() {
        assert!(!PROFILES.is_empty());
        for profile in PROFILES {
            assert_eq!(profile.move_view, 4, "{}", profile.name);
            assert!(profile.create_slot >= 10, "{}", profile.name);
            assert!(
                profile.remove_slot > profile.create_slot,
                "{}",
                profile.name
            );
            if let Some(rename) = profile.rename_slot {
                assert!(rename > profile.remove_slot, "{}", profile.name);
            }
            if let Some(wp) = profile.wallpaper_slot {
                assert_eq!(
                    Some(wp),
                    profile.rename_slot.map(|r| r + 1),
                    "{}",
                    profile.name
                );
            }
        }
    }
    #[test]
    fn history_survives_reorder_and_removal() {
        let mut h = History::default();
        let mut s = Snapshot {
            desktops: vec![
                Desktop {
                    id: 1,
                    name: "a".into(),
                },
                Desktop {
                    id: 2,
                    name: "b".into(),
                },
            ],
            current: 0,
        };
        h.record(&s);
        s.current = 1;
        h.record(&s);
        assert_eq!(h.previous(&s), Some(0));
        s.desktops.reverse();
        s.current = 0;
        h.record(&s);
        assert_eq!(h.previous(&s), Some(1));
        s.desktops.pop();
        h.record(&s);
        assert_eq!(h.previous(&s), None);
    }
    /// Opt-in integration check; never run on CI or a noninteractive desktop.
    #[test]
    #[ignore = "Temporarily switches to the next desktop and restores the original"]
    fn live_switch_and_registry_notification() {
        use crate::platform::{events::Watcher, wide};
        use windows_sys::Win32::{
            Foundation::*, System::LibraryLoader::GetModuleHandleW, UI::WindowsAndMessaging::*,
        };
        unsafe extern "system" fn proc(h: HWND, m: u32, w: usize, l: isize) -> isize {
            unsafe { DefWindowProcW(h, m, w, l) }
        }
        struct Apartment;
        impl Drop for Apartment {
            fn drop(&mut self) {
                unsafe {
                    CoUninitialize();
                }
            }
        }
        struct Window(HWND);
        impl Drop for Window {
            fn drop(&mut self) {
                unsafe {
                    DestroyWindow(self.0);
                }
            }
        }
        struct Restore<'a>(&'a DesktopManager, u128);
        impl Drop for Restore<'_> {
            fn drop(&mut self) {
                if let Ok(s) = self.0.snapshot() {
                    if let Some(n) = s.desktops.iter().position(|d| d.id == self.1) {
                        let _ = self.0.switch(n);
                    }
                }
            }
        }
        unsafe {
            check(CoInitializeEx(
                std::ptr::null(),
                COINIT_APARTMENTTHREADED as u32,
            ))
            .unwrap();
            let _apartment = Apartment;
            let manager = DesktopManager::connect().unwrap();
            let initial = manager.snapshot().unwrap();
            assert!(
                initial.desktops.len() > 1,
                "Create a second desktop before running this test"
            );
            let class = wide("WVDH.IntegrationTest");
            let wc = WNDCLASSW {
                hInstance: GetModuleHandleW(std::ptr::null()),
                lpfnWndProc: Some(proc),
                lpszClassName: class.as_ptr(),
                ..std::mem::zeroed()
            };
            RegisterClassW(&wc);
            let window = Window(CreateWindowExW(
                0,
                class.as_ptr(),
                class.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                std::ptr::null_mut(),
                wc.hInstance,
                std::ptr::null(),
            ));
            assert!(!window.0.is_null());
            let _watcher = Watcher::start(window.0).unwrap();
            let _restore = Restore(&manager, initial.active().id);
            let next = (initial.current + 1) % initial.desktops.len();
            manager.switch(next).unwrap();
            let start = std::time::Instant::now();
            let mut received = false;
            while start.elapsed() < std::time::Duration::from_secs(3) {
                let mut msg: MSG = std::mem::zeroed();
                while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    if msg.hwnd == window.0
                        && msg.message == crate::platform::events::DESKTOP_CHANGED
                    {
                        received = true;
                    }
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                if received {
                    break;
                }
                MsgWaitForMultipleObjects(
                    0,
                    std::ptr::null(),
                    0,
                    3000 - start.elapsed().as_millis().min(3000) as u32,
                    QS_ALLINPUT,
                );
            }
            assert!(
                received,
                "No registry notification after switching desktops"
            );
            assert_eq!(
                manager.snapshot().unwrap().active().id,
                initial.desktops[next].id
            );
        }
    }
}
