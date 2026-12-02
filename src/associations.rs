//! Windows registered file handlers, resolved again when the operator selects one.
use crate::errors::ErrorCode;
use std::path::Path;

#[derive(serde::Serialize)]
pub struct Application {
    id: String,
    label: String,
}

#[cfg(not(windows))]
pub fn applications(_: &Path) -> anyhow::Result<Vec<Application>> {
    Ok(Vec::new())
}

#[cfg(not(windows))]
pub fn open(_: &Path, _: &str) -> anyhow::Result<()> {
    return Err(
        crate::errors::error(ErrorCode::FileOpenUnavailable, "此操作需要 Windows。").into(),
    );
}

#[cfg(windows)]
pub use windows::{applications, open};

#[cfg(windows)]
mod windows {
    use super::*;
    use std::{
        ffi::c_void,
        os::windows::ffi::OsStrExt,
        ptr::{null, null_mut},
    };
    use windows_sys::{
        Win32::{
            System::Com::{
                COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
            },
            UI::Shell::{
                ASSOC_FILTER_NONE, BHID_DataObject, SHAssocEnumHandlers,
                SHCreateItemFromParsingName,
            },
        },
        core::{GUID, HRESULT},
    };

    type Raw = *mut c_void;
    #[repr(C)]
    struct Unknown {
        query: unsafe extern "system" fn(Raw, *const GUID, *mut Raw) -> HRESULT,
        add_ref: unsafe extern "system" fn(Raw) -> u32,
        release: unsafe extern "system" fn(Raw) -> u32,
    }
    #[repr(C)]
    struct Enumerator {
        base: Unknown,
        next: unsafe extern "system" fn(Raw, u32, *mut Raw, *mut u32) -> HRESULT,
    }
    type ReadName = unsafe extern "system" fn(Raw, *mut *mut u16) -> HRESULT;
    #[repr(C)]
    struct Handler {
        base: Unknown,
        name: ReadName,
        label: ReadName,
        icon: unsafe extern "system" fn(Raw, *mut *mut u16, *mut i32) -> HRESULT,
        is_recommended: unsafe extern "system" fn(Raw) -> HRESULT,
        make_default: unsafe extern "system" fn(Raw, *const u16) -> HRESULT,
        invoke: unsafe extern "system" fn(Raw, Raw) -> HRESULT,
    }
    #[repr(C)]
    struct ShellItem {
        base: Unknown,
        bind: unsafe extern "system" fn(Raw, Raw, *const GUID, *const GUID, *mut Raw) -> HRESULT,
    }

    struct Com;
    impl Com {
        fn open() -> anyhow::Result<Self> {
            // SAFETY: This worker balances its apartment initialization in Drop.
            status(unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) })?;
            Ok(Self)
        }
    }
    impl Drop for Com {
        fn drop(&mut self) {
            unsafe { CoUninitialize() }
        }
    }

    struct Object(Raw);
    impl Object {
        unsafe fn vtable<T>(&self) -> &T {
            // SAFETY: The caller selects the interface returned by the corresponding Shell API.
            unsafe { &**self.0.cast::<*const T>() }
        }
    }
    impl Drop for Object {
        fn drop(&mut self) {
            // SAFETY: Objects own one COM reference and every interface begins with IUnknown.
            unsafe {
                (self.vtable::<Unknown>().release)(self.0);
            }
        }
    }

    fn status(code: HRESULT) -> anyhow::Result<()> {
        crate::errors::require(
            code >= 0,
            ErrorCode::FileOpenFailed,
            format!("Windows 无法处理此文件关联（0x{:08x}）。", code as u32),
        )?;
        Ok(())
    }
    fn read_name(object: &Object, function: ReadName) -> Option<String> {
        let mut name = null_mut();
        // SAFETY: GetName/GetUIName return a NUL-terminated string owned by this caller.
        if unsafe { function(object.0, &mut name) } < 0 || name.is_null() {
            return None;
        }
        let value = unsafe {
            let mut end = 0;
            while *name.add(end) != 0 {
                end += 1;
            }
            let value = String::from_utf16_lossy(std::slice::from_raw_parts(name, end));
            CoTaskMemFree(name.cast());
            value
        };
        (!value.is_empty()).then_some(value)
    }

    fn handlers(path: &Path) -> anyhow::Result<Vec<(Application, Object)>> {
        let Some(ext) = path.extension().filter(|_| path.is_file()) else {
            return Ok(Vec::new());
        };
        let extension = format!(".{}", ext.to_string_lossy())
            .encode_utf16()
            .chain([0])
            .collect::<Vec<_>>();
        let mut output = null_mut();
        // SAFETY: extension and output are live and the Shell returns IEnumAssocHandlers.
        status(unsafe { SHAssocEnumHandlers(extension.as_ptr(), ASSOC_FILTER_NONE, &mut output) })?;
        if output.is_null() {
            return Ok(Vec::new());
        }
        let iterator = Object(output);
        let mut seen = std::collections::HashSet::new();
        let mut list = Vec::new();
        for _ in 0..64 {
            let mut handler = null_mut();
            let mut fetched = 0;
            // SAFETY: Next requests only one IAssocHandler into a single output slot.
            status(unsafe {
                (iterator.vtable::<Enumerator>().next)(iterator.0, 1, &mut handler, &mut fetched)
            })?;
            if fetched == 0 || handler.is_null() {
                break;
            }
            let handler = Object(handler);
            // SAFETY: The enumeration returned IAssocHandler.
            let vtable = unsafe { handler.vtable::<Handler>() };
            if let (Some(id), Some(label)) = (
                read_name(&handler, vtable.name),
                read_name(&handler, vtable.label),
            ) && seen.insert(id.clone())
            {
                list.push((Application { id, label }, handler));
            }
        }
        Ok(list)
    }
    pub fn applications(path: &Path) -> anyhow::Result<Vec<Application>> {
        let _apartment = Com::open()?;
        Ok(handlers(path)?.into_iter().map(|(app, _)| app).collect())
    }
    pub fn open(path: &Path, id: &str) -> anyhow::Result<()> {
        let _apartment = Com::open()?;
        let (_, handler) = handlers(path)?
            .into_iter()
            .find(|(app, _)| app.id == id)
            .ok_or_else(|| crate::errors::error(ErrorCode::NotFound, "此应用已不可用。"))?;
        const SHELL_ITEM: GUID = GUID::from_u128(0x43826d1e_e718_42ee_bc55_a1e261c37bfe);
        const DATA_OBJECT: GUID = GUID::from_u128(0x0000010e_0000_0000_c000_000000000046);
        let wide = path
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>();
        let mut item = null_mut();
        // SAFETY: The output is an IShellItem for exactly the already validated path.
        status(unsafe {
            SHCreateItemFromParsingName(wide.as_ptr(), null_mut(), &SHELL_ITEM, &mut item)
        })?;
        crate::errors::require(!item.is_null(), ErrorCode::FileOpenFailed, "无法读取文件。")?;
        let item = Object(item);
        let mut data = null_mut();
        // SAFETY: Bind returns IDataObject and Invoke consumes it only for the duration of the call.
        status(unsafe {
            (item.vtable::<ShellItem>().bind)(
                item.0,
                null_mut(),
                &BHID_DataObject,
                &DATA_OBJECT,
                &mut data,
            )
        })?;
        crate::errors::require(!data.is_null(), ErrorCode::FileOpenFailed, "无法准备文件。")?;
        let data = Object(data);
        status(unsafe { (handler.vtable::<Handler>().invoke)(handler.0, data.0) })
    }
}
