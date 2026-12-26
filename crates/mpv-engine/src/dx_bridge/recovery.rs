use super::*;

impl RenderThreadContext {
    pub(super) fn recover_device(&mut self) -> bool {
        let (target_w, target_h) = {
            let (lock, cvar) = &*self.shared;
            let guard = lock_unpoisoned(lock);
            let guard = match cvar.wait_timeout_while(guard, Duration::from_millis(500), |st| {
                has_non_pinned_in_use_slot(st)
            }) {
                Ok((g, _)) => g,
                Err(e) => e.into_inner().0,
            };
            (
                if guard.current_width > 0 {
                    guard.current_width
                } else {
                    1280
                },
                if guard.current_height > 0 {
                    guard.current_height
                } else {
                    720
                },
            )
        };

        self.cleanup_d3d11(false);

        if self.init_d3d11().is_err() {
            return false;
        }
        unsafe {
            let _ = wglMakeCurrent(self.hdc, self.hglrc);
        }
        self.allocate_buffers(target_w, target_h)
    }

    pub(super) fn teardown(&mut self) {
        unsafe {
            if !self.mpv_gl_ctx.is_null() {
                (self.mpv_client.api().render_context_set_update_callback)(
                    self.mpv_gl_ctx,
                    None,
                    std::ptr::null_mut(),
                );
            }
            let _ = wglMakeCurrent(self.hdc, self.hglrc);
            if !self.mpv_gl_ctx.is_null() {
                (self.mpv_client.api().render_context_free)(self.mpv_gl_ctx);
                self.mpv_gl_ctx = std::ptr::null_mut();
            }
        }

        self.cleanup_d3d11(true);

        unsafe {
            let _ = wglMakeCurrent(HDC::default(), HGLRC::default());
            if !self.hglrc.is_invalid() {
                let _ = wglDeleteContext(self.hglrc);
                self.hglrc = HGLRC::default();
            }
            if !self.hdc.is_invalid() && !self.hwnd.is_invalid() {
                let _ = ReleaseDC(Some(self.hwnd), self.hdc);
                self.hdc = HDC::default();
            }
            if !self.hwnd.is_invalid() {
                let _ = DestroyWindow(self.hwnd);
                self.hwnd = HWND::default();
            }
            if !self.wake_raw.is_null() {
                drop(Arc::from_raw(self.wake_raw));
                self.wake_raw = std::ptr::null();
            }
        }
    }
}
