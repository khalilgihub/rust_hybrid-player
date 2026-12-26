use super::*;

type FnWglCreateContextAttribsArb =
    unsafe extern "system" fn(hdc: HDC, share: HGLRC, attrib_list: *const c_int) -> HGLRC;
type FnWglDxOpenDeviceNv = unsafe extern "system" fn(dx_device: *mut c_void) -> HANDLE;
type FnWglDxCloseDeviceNv = unsafe extern "system" fn(h_device: HANDLE) -> i32;
type FnWglDxRegisterObjectNv = unsafe extern "system" fn(
    h_device: HANDLE,
    dx_object: *mut c_void,
    name: u32,
    type_: u32,
    access: u32,
) -> HANDLE;
type FnWglDxUnregisterObjectNv =
    unsafe extern "system" fn(h_device: HANDLE, h_object: HANDLE) -> i32;
type FnWglDxLockObjectsNv =
    unsafe extern "system" fn(h_device: HANDLE, count: i32, objects: *mut HANDLE) -> i32;
type FnWglDxUnlockObjectsNv =
    unsafe extern "system" fn(h_device: HANDLE, count: i32, objects: *mut HANDLE) -> i32;

type FnGlGenFramebuffers = unsafe extern "system" fn(n: i32, framebuffers: *mut u32);
type FnGlBindFramebuffer = unsafe extern "system" fn(target: u32, framebuffer: u32);
type FnGlFramebufferTexture2D = unsafe extern "system" fn(
    target: u32,
    attachment: u32,
    textarget: u32,
    texture: u32,
    level: i32,
);
type FnGlCheckFramebufferStatus = unsafe extern "system" fn(target: u32) -> u32;
type FnGlDeleteFramebuffers = unsafe extern "system" fn(n: i32, framebuffers: *const u32);

type FnGlGenTextures = unsafe extern "system" fn(n: i32, textures: *mut u32);
type FnGlDeleteTextures = unsafe extern "system" fn(n: i32, textures: *const u32);
type FnGlBindTexture = unsafe extern "system" fn(target: u32, texture: u32);
type FnGlTexParameteri = unsafe extern "system" fn(target: u32, pname: u32, param: c_int);
type FnGlGetString = unsafe extern "system" fn(name: u32) -> *const u8;

pub(super) struct GlProcs {
    pub(super) wgl_dx_open_device: FnWglDxOpenDeviceNv,
    pub(super) wgl_dx_close_device: FnWglDxCloseDeviceNv,
    pub(super) wgl_dx_register_object: FnWglDxRegisterObjectNv,
    pub(super) wgl_dx_unregister_object: FnWglDxUnregisterObjectNv,
    pub(super) wgl_dx_lock_objects: FnWglDxLockObjectsNv,
    pub(super) wgl_dx_unlock_objects: FnWglDxUnlockObjectsNv,

    pub(super) gl_gen_framebuffers: FnGlGenFramebuffers,
    pub(super) gl_bind_framebuffer: FnGlBindFramebuffer,
    pub(super) gl_framebuffer_texture_2d: FnGlFramebufferTexture2D,
    pub(super) gl_check_framebuffer_status: FnGlCheckFramebufferStatus,
    pub(super) gl_delete_framebuffers: FnGlDeleteFramebuffers,

    pub(super) gl_gen_textures: FnGlGenTextures,
    pub(super) gl_delete_textures: FnGlDeleteTextures,
    pub(super) gl_bind_texture: FnGlBindTexture,
    pub(super) gl_tex_parameteri: FnGlTexParameteri,
    pub(super) gl_get_string: FnGlGetString,
}

fn cached_opengl32_module() -> Option<HMODULE> {
    static OPENGL32: OnceLock<isize> = OnceLock::new();
    let raw = *OPENGL32.get_or_init(|| unsafe {
        LoadLibraryA(PCSTR(c"opengl32.dll".as_ptr() as *const u8))
            .map(|h| h.0 as isize)
            .unwrap_or(0)
    });
    if raw == 0 {
        None
    } else {
        Some(HMODULE(raw as *mut c_void))
    }
}

unsafe fn get_wgl_proc(name: &CStr) -> *mut c_void {
    let p = wglGetProcAddress(PCSTR(name.as_ptr() as *const u8));
    let ptr = p.map(|f| f as *mut c_void).unwrap_or(std::ptr::null_mut());
    let addr = ptr as usize;
    if ptr.is_null() || addr == 1 || addr == 2 || addr == 3 || addr == usize::MAX {
        if let Some(h_gl) = cached_opengl32_module() {
            if let Some(f) = GetProcAddress(h_gl, PCSTR(name.as_ptr() as *const u8)) {
                return f as *mut c_void;
            }
        }
        return std::ptr::null_mut();
    }
    ptr
}

unsafe extern "C" fn mpv_get_gl_proc_address(
    _ctx: *mut c_void,
    name: *const c_char,
) -> *mut c_void {
    if name.is_null() {
        return std::ptr::null_mut();
    }
    get_wgl_proc(CStr::from_ptr(name))
}

unsafe fn load_proc<T>(name: &'static [u8]) -> Result<T> {
    let cstr = CStr::from_bytes_with_nul(name)
        .map_err(|_| MpvError::Wgl("invalid proc name".to_owned()))?;
    let p = get_wgl_proc(cstr);
    if p.is_null() {
        return Err(MpvError::Wgl(format!(
            "missing OpenGL/WGL procedure: {}",
            cstr.to_string_lossy()
        )));
    }
    Ok(std::mem::transmute_copy(&p))
}

impl GlProcs {
    unsafe fn load() -> Result<Self> {
        Ok(Self {
            wgl_dx_open_device: load_proc(b"wglDXOpenDeviceNV\0")?,
            wgl_dx_close_device: load_proc(b"wglDXCloseDeviceNV\0")?,
            wgl_dx_register_object: load_proc(b"wglDXRegisterObjectNV\0")?,
            wgl_dx_unregister_object: load_proc(b"wglDXUnregisterObjectNV\0")?,
            wgl_dx_lock_objects: load_proc(b"wglDXLockObjectsNV\0")?,
            wgl_dx_unlock_objects: load_proc(b"wglDXUnlockObjectsNV\0")?,
            gl_gen_framebuffers: load_proc(b"glGenFramebuffers\0")?,
            gl_bind_framebuffer: load_proc(b"glBindFramebuffer\0")?,
            gl_framebuffer_texture_2d: load_proc(b"glFramebufferTexture2D\0")?,
            gl_check_framebuffer_status: load_proc(b"glCheckFramebufferStatus\0")?,
            gl_delete_framebuffers: load_proc(b"glDeleteFramebuffers\0")?,
            gl_gen_textures: load_proc(b"glGenTextures\0")?,
            gl_delete_textures: load_proc(b"glDeleteTextures\0")?,
            gl_bind_texture: load_proc(b"glBindTexture\0")?,
            gl_tex_parameteri: load_proc(b"glTexParameteri\0")?,
            gl_get_string: load_proc(b"glGetString\0")?,
        })
    }
}

impl RenderThreadContext {
    pub(super) fn init_gl(&mut self) -> Result<()> {
        unsafe {
            let h_inst = GetModuleHandleW(PCWSTR::null())
                .map_err(|e| MpvError::Wgl(format!("GetModuleHandleW: {e}")))?;

            let class_name: Vec<u16> = "HybridDxBridgeGLDummy\0".encode_utf16().collect();
            let title: Vec<u16> = "Dummy\0".encode_utf16().collect();

            unsafe extern "system" fn dummy_wnd_proc(
                hwnd: HWND,
                msg: u32,
                wparam: WPARAM,
                lparam: LPARAM,
            ) -> LRESULT {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }

            let wc = WNDCLASSW {
                lpfnWndProc: Some(dummy_wnd_proc),
                hInstance: h_inst.into(),
                lpszClassName: PCWSTR(class_name.as_ptr()),
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class_name.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(h_inst.into()),
                None,
            )
            .map_err(|e| MpvError::Wgl(format!("CreateWindowExW failed: {e}")))?;

            let hdc = GetDC(Some(hwnd));
            if hdc.is_invalid() {
                let _ = DestroyWindow(hwnd);
                return Err(MpvError::Wgl("GetDC failed".to_owned()));
            }

            let pfd = PIXELFORMATDESCRIPTOR {
                nSize: std::mem::size_of::<PIXELFORMATDESCRIPTOR>() as u16,
                nVersion: 1,
                dwFlags: PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER,
                iPixelType: PFD_TYPE_RGBA,
                cColorBits: 32,
                cDepthBits: 24,
                cStencilBits: 8,
                iLayerType: PFD_MAIN_PLANE.0 as u8,
                ..Default::default()
            };

            let fmt = ChoosePixelFormat(hdc, &pfd);
            if fmt == 0 || SetPixelFormat(hdc, fmt, &pfd).is_err() {
                let _ = ReleaseDC(Some(hwnd), hdc);
                let _ = DestroyWindow(hwnd);
                return Err(MpvError::Wgl(
                    "ChoosePixelFormat/SetPixelFormat failed".to_owned(),
                ));
            }

            let temp_ctx = wglCreateContext(hdc).map_err(|e| {
                let _ = ReleaseDC(Some(hwnd), hdc);
                let _ = DestroyWindow(hwnd);
                MpvError::Wgl(format!("wglCreateContext failed: {e}"))
            })?;

            if wglMakeCurrent(hdc, temp_ctx).is_err() {
                let _ = wglDeleteContext(temp_ctx);
                let _ = ReleaseDC(Some(hwnd), hdc);
                let _ = DestroyWindow(hwnd);
                return Err(MpvError::Wgl("wglMakeCurrent(temp) failed".to_owned()));
            }

            let mut final_ctx = temp_ctx;
            let create_attribs_ptr = get_wgl_proc(c"wglCreateContextAttribsARB");
            if !create_attribs_ptr.is_null() {
                let wgl_create_attribs: FnWglCreateContextAttribsArb =
                    std::mem::transmute_copy(&create_attribs_ptr);
                let attribs = [
                    WGL_CONTEXT_MAJOR_VERSION_ARB,
                    3,
                    WGL_CONTEXT_MINOR_VERSION_ARB,
                    3,
                    WGL_CONTEXT_PROFILE_MASK_ARB,
                    WGL_CONTEXT_CORE_PROFILE_BIT_ARB,
                    0,
                ];
                let core_ctx = wgl_create_attribs(hdc, HGLRC::default(), attribs.as_ptr());
                if !core_ctx.is_invalid() {
                    let _ = wglMakeCurrent(HDC::default(), HGLRC::default());
                    let _ = wglDeleteContext(temp_ctx);
                    final_ctx = core_ctx;
                    let _ = wglMakeCurrent(hdc, final_ctx);
                }
            }

            let procs = GlProcs::load().inspect_err(|_| {
                let _ = wglMakeCurrent(HDC::default(), HGLRC::default());
                let _ = wglDeleteContext(final_ctx);
                let _ = ReleaseDC(Some(hwnd), hdc);
                let _ = DestroyWindow(hwnd);
            })?;

            let vendor_ptr = (procs.gl_get_string)(GL_VENDOR);
            let renderer_ptr = (procs.gl_get_string)(GL_RENDERER);
            let vendor = if vendor_ptr.is_null() {
                "unknown".into()
            } else {
                CStr::from_ptr(vendor_ptr as *const c_char).to_string_lossy()
            };
            let renderer = if renderer_ptr.is_null() {
                "unknown".into()
            } else {
                CStr::from_ptr(renderer_ptr as *const c_char).to_string_lossy()
            };
            eprintln!("[mpv-dx-bridge] OpenGL Vendor: {vendor}, Renderer: {renderer}");

            let _ = wglMakeCurrent(HDC::default(), HGLRC::default());

            self.hwnd = hwnd;
            self.hdc = hdc;
            self.hglrc = final_ctx;
            self.procs = Some(procs);
            Ok(())
        }
    }

    pub(super) fn init_d3d11(&mut self) -> Result<()> {
        unsafe {
            let _ = wglMakeCurrent(self.hdc, self.hglrc);
            let target_luid: LUID = self.d3d12_device.GetAdapterLuid();

            let procs = self
                .procs
                .as_ref()
                .ok_or_else(|| MpvError::Wgl("GL procs not loaded".to_owned()))?;
            let gl_vendor_ptr = (procs.gl_get_string)(GL_VENDOR);
            let gl_vendor = if gl_vendor_ptr.is_null() {
                String::new()
            } else {
                CStr::from_ptr(gl_vendor_ptr as *const c_char)
                    .to_string_lossy()
                    .into_owned()
            };

            let factory: IDXGIFactory1 = CreateDXGIFactory1()
                .map_err(|e| MpvError::D3dInterop(format!("CreateDXGIFactory1 failed: {e}")))?;

            let mut exact_luid_adapters: Vec<IDXGIAdapter1> = Vec::new();
            let mut vendor_matched: Vec<IDXGIAdapter1> = Vec::new();
            let mut fallback: Vec<IDXGIAdapter1> = Vec::new();

            let mut idx = 0u32;
            loop {
                match factory.EnumAdapters1(idx) {
                    Ok(adapter) => {
                        if let Ok(desc) = adapter.GetDesc1() {
                            if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                                idx += 1;
                                continue;
                            }
                            if desc.AdapterLuid.LowPart == target_luid.LowPart
                                && desc.AdapterLuid.HighPart == target_luid.HighPart
                            {
                                exact_luid_adapters.push(adapter);
                            } else if (desc.VendorId == self.adapter_info.vendor
                                && desc.DeviceId == self.adapter_info.device)
                                || is_gl_vendor_match(&gl_vendor, desc.VendorId)
                            {
                                vendor_matched.push(adapter);
                            } else {
                                fallback.push(adapter);
                            }
                        }
                        idx += 1;
                    }
                    Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                    Err(_) => break,
                }
            }

            let feature_levels = [
                D3D_FEATURE_LEVEL_11_1,
                D3D_FEATURE_LEVEL_11_0,
                D3D_FEATURE_LEVEL_10_1,
                D3D_FEATURE_LEVEL_10_0,
            ];

            let mut opened = false;
            let try_adapter = |this: &mut Self,
                               adapter: Option<&IDXGIAdapter>,
                               drv_type: D3D_DRIVER_TYPE|
             -> bool {
                let mut dev: Option<ID3D11Device> = None;
                let mut ctx: Option<ID3D11DeviceContext> = None;
                let mut fl = D3D_FEATURE_LEVEL::default();

                let mut hr = D3D11CreateDevice(
                    adapter,
                    drv_type,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&feature_levels),
                    D3D11_SDK_VERSION,
                    Some(&mut dev),
                    Some(&mut fl),
                    Some(&mut ctx),
                );
                if hr.is_err() {
                    hr = D3D11CreateDevice(
                        adapter,
                        drv_type,
                        HMODULE::default(),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        Some(&feature_levels[1..]),
                        D3D11_SDK_VERSION,
                        Some(&mut dev),
                        Some(&mut fl),
                        Some(&mut ctx),
                    );
                }
                if hr.is_err() {
                    return false;
                }
                let (Some(dev), Some(ctx)) = (dev, ctx) else {
                    return false;
                };
                let Ok(dev5) = dev.cast::<ID3D11Device5>() else {
                    return false;
                };
                let Ok(ctx4) = ctx.cast::<ID3D11DeviceContext4>() else {
                    return false;
                };

                let Some(procs) = this.procs.as_ref() else {
                    return false;
                };
                let h_gl_dev = (procs.wgl_dx_open_device)(dev.as_raw());
                if h_gl_dev.is_invalid() {
                    return false;
                }

                // Create two independent shared fences (no IDXGIKeyedMutex):
                // 1) produce_fence: D3D11 signals -> DX12 waits
                // 2) consume_fence: DX12 signals -> D3D11 waits
                let create_shared_fence_pair = || -> Option<(ID3D11Fence, ID3D12Fence)> {
                    let mut fence_opt: Option<ID3D11Fence> = None;
                    let fence: ID3D11Fence = dev5
                        .CreateFence(0, D3D11_FENCE_FLAG_SHARED, &mut fence_opt)
                        .ok()
                        .and(fence_opt)?;
                    let fence_nt_handle =
                        fence.CreateSharedHandle(None, GENERIC_ALL.0, None).ok()?;
                    let mut d3d12_fence_opt: Option<ID3D12Fence> = None;
                    let d3d12_fence_res = this
                        .d3d12_device
                        .OpenSharedHandle(fence_nt_handle, &mut d3d12_fence_opt);
                    let _ = CloseHandle(fence_nt_handle);
                    let d3d12_fence = d3d12_fence_res.ok().and(d3d12_fence_opt)?;
                    Some((fence, d3d12_fence))
                };

                let Some((produce_d3d11, produce_d3d12)) = create_shared_fence_pair() else {
                    let _ = (procs.wgl_dx_close_device)(h_gl_dev);
                    return false;
                };
                let Some((consume_d3d11, consume_d3d12)) = create_shared_fence_pair() else {
                    let _ = (procs.wgl_dx_close_device)(h_gl_dev);
                    return false;
                };

                {
                    let (lock, _) = &*this.shared;
                    let mut st = lock_unpoisoned(lock);
                    st.d3d12_produce_fence = Some(produce_d3d12);
                    st.d3d12_consume_fence = Some(consume_d3d12);
                    st.produce_fence_value = 0;
                    st.consume_fence_value = 0;
                    st.fence_epoch = st.fence_epoch.saturating_add(1);
                }

                this.d3d11_device = Some(dev5);
                this.d3d11_context = Some(ctx4);
                this.d3d11_produce_fence = Some(produce_d3d11);
                this.d3d11_consume_fence = Some(consume_d3d11);
                this.gl_hdevice = h_gl_dev.0 as isize;
                true
            };

            for a in exact_luid_adapters
                .iter()
                .chain(vendor_matched.iter())
                .chain(fallback.iter())
            {
                if let Ok(base_adapter) = a.cast::<IDXGIAdapter>() {
                    if try_adapter(self, Some(&base_adapter), D3D_DRIVER_TYPE_UNKNOWN) {
                        opened = true;
                        break;
                    }
                }
            }

            if !opened {
                opened = try_adapter(self, None, D3D_DRIVER_TYPE_HARDWARE);
            }

            let _ = wglMakeCurrent(HDC::default(), HGLRC::default());

            if !opened || self.gl_hdevice == 0 {
                return Err(MpvError::D3dInterop(
                    "failed to create LUID-matched D3D11 device or open WGL_NV_DX_interop2 device"
                        .to_owned(),
                ));
            }
            Ok(())
        }
    }

    pub(super) fn init_mpv_render(&mut self) -> Result<()> {
        unsafe {
            let _ = wglMakeCurrent(self.hdc, self.hglrc);

            let mut gl_init = mpv_opengl_init_params {
                get_proc_address: Some(mpv_get_gl_proc_address),
                get_proc_address_ctx: std::ptr::null_mut(),
            };
            let mut advanced_control: c_int = 1;
            let api_type = MPV_RENDER_API_TYPE_OPENGL.as_ptr() as *mut c_void;

            let mut params = [
                mpv_render_param {
                    type_: MPV_RENDER_PARAM_API_TYPE,
                    data: api_type,
                },
                mpv_render_param {
                    type_: MPV_RENDER_PARAM_OPENGL_INIT_PARAMS,
                    data: (&mut gl_init as *mut mpv_opengl_init_params).cast(),
                },
                mpv_render_param {
                    type_: MPV_RENDER_PARAM_ADVANCED_CONTROL,
                    data: (&mut advanced_control as *mut c_int).cast(),
                },
                mpv_render_param {
                    type_: MPV_RENDER_PARAM_INVALID,
                    data: std::ptr::null_mut(),
                },
            ];

            let api = self.mpv_client.api();
            let mut ctx: *mut mpv_render_context = std::ptr::null_mut();
            let mut err = (api.render_context_create)(
                &mut ctx,
                self.mpv_client.raw_handle(),
                params.as_mut_ptr(),
            );
            let advanced_control_accepted = err >= 0;
            if err < 0 {
                let mut fallback = [
                    mpv_render_param {
                        type_: MPV_RENDER_PARAM_API_TYPE,
                        data: api_type,
                    },
                    mpv_render_param {
                        type_: MPV_RENDER_PARAM_OPENGL_INIT_PARAMS,
                        data: (&mut gl_init as *mut mpv_opengl_init_params).cast(),
                    },
                    mpv_render_param {
                        type_: MPV_RENDER_PARAM_INVALID,
                        data: std::ptr::null_mut(),
                    },
                ];
                err = (api.render_context_create)(
                    &mut ctx,
                    self.mpv_client.raw_handle(),
                    fallback.as_mut_ptr(),
                );
            }

            if err < 0 || ctx.is_null() {
                let _ = wglMakeCurrent(HDC::default(), HGLRC::default());
                return Err(MpvError::Api {
                    code: err,
                    message: format!(
                        "mpv_render_context_create failed: {}",
                        api.error_message(err)
                    ),
                });
            }

            (api.render_context_set_update_callback)(
                ctx,
                Some(on_mpv_render_update),
                self.wake_raw as *mut c_void,
            );
            perf::log(
                "dx.render_ctx",
                &format!("advanced_control_created={advanced_control_accepted}"),
            );
            let _ = wglMakeCurrent(HDC::default(), HGLRC::default());
            self.mpv_gl_ctx = ctx;
            Ok(())
        }
    }
}

fn is_gl_vendor_match(gl_vendor: &str, dxgi_vendor_id: u32) -> bool {
    let v = gl_vendor.to_ascii_lowercase();
    if v.contains("intel") && dxgi_vendor_id == 0x8086 {
        return true;
    }
    if v.contains("nvidia") && dxgi_vendor_id == 0x10DE {
        return true;
    }
    if (v.contains("amd") || v.contains("ati") || v.contains("advanced micro devices"))
        && (dxgi_vendor_id == 0x1002 || dxgi_vendor_id == 0x1022)
    {
        return true;
    }
    false
}
