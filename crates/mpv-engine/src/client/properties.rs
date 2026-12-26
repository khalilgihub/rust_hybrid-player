use super::*;

impl MpvClient {
    pub fn observe_property(&self, name: &str) -> Result<u64> {
        match &self.backend {
            MpvClientBackend::LibMpv(inner) => {
                let _sync = crate::dx_bridge::perf::SyncCall::start("observe_property", name);
                let id = inner.next_userdata.fetch_add(1, Ordering::Relaxed);
                let c_name = to_cstring(name)?;
                let code = unsafe {
                    (inner.api.observe_property)(inner.handle, id, c_name.as_ptr(), MPV_FORMAT_NODE)
                };
                inner.api.check(code)?;
                Ok(id)
            }
            MpvClientBackend::Subprocess(sub) => {
                let id = sub.next_request_id.fetch_add(1, Ordering::Relaxed);
                let _ = self.subprocess_command_sync(
                    sub,
                    serde_json::json!(["observe_property", id, name]),
                )?;
                Ok(id)
            }
        }
    }

    pub fn unobserve_property(&self, id: u64) -> Result<()> {
        match &self.backend {
            MpvClientBackend::LibMpv(inner) => {
                let _sync = crate::dx_bridge::perf::SyncCall::start("unobserve_property", "");
                let code = unsafe { (inner.api.unobserve_property)(inner.handle, id) };
                inner.api.check(code)
            }
            MpvClientBackend::Subprocess(sub) => {
                let _ = self
                    .subprocess_command_sync(sub, serde_json::json!(["unobserve_property", id]))?;
                Ok(())
            }
        }
    }

    pub fn set_property_string(&self, name: &str, value: &str) -> Result<()> {
        match &self.backend {
            MpvClientBackend::LibMpv(inner) => {
                let _sync = crate::dx_bridge::perf::SyncCall::start("set_property_string", name);
                let c_name = to_cstring(name)?;
                let c_val = to_cstring(value)?;
                let code = unsafe {
                    (inner.api.set_property_string)(inner.handle, c_name.as_ptr(), c_val.as_ptr())
                };
                inner.api.check(code)
            }
            MpvClientBackend::Subprocess(sub) => {
                let _ = self.subprocess_command_sync(
                    sub,
                    serde_json::json!(["set_property", name, value]),
                )?;
                Ok(())
            }
        }
    }

    pub fn set_property_bool(&self, name: &str, value: bool) -> Result<()> {
        match &self.backend {
            MpvClientBackend::LibMpv(_) => {
                self.set_property_string(name, if value { "yes" } else { "no" })
            }
            MpvClientBackend::Subprocess(sub) => {
                let _ = self.subprocess_command_sync(
                    sub,
                    serde_json::json!(["set_property", name, value]),
                )?;
                Ok(())
            }
        }
    }

    pub fn set_property_f64(&self, name: &str, value: f64) -> Result<()> {
        match &self.backend {
            MpvClientBackend::LibMpv(_) => self.set_property_string(name, &value.to_string()),
            MpvClientBackend::Subprocess(sub) => {
                let _ = self.subprocess_command_sync(
                    sub,
                    serde_json::json!(["set_property", name, value]),
                )?;
                Ok(())
            }
        }
    }

    pub fn set_property_i64(&self, name: &str, value: i64) -> Result<()> {
        match &self.backend {
            MpvClientBackend::LibMpv(_) => self.set_property_string(name, &value.to_string()),
            MpvClientBackend::Subprocess(sub) => {
                let _ = self.subprocess_command_sync(
                    sub,
                    serde_json::json!(["set_property", name, value]),
                )?;
                Ok(())
            }
        }
    }

    pub fn get_property_json(&self, name: &str) -> Result<Value> {
        match &self.backend {
            MpvClientBackend::LibMpv(inner) => {
                let _sync = crate::dx_bridge::perf::SyncCall::start("get_property_json", name);
                let c_name = to_cstring(name)?;
                let mut node = mpv_node {
                    u: crate::ffi::mpv_node_union { int64: 0 },
                    format: 0,
                };
                let code = unsafe {
                    (inner.api.get_property)(
                        inner.handle,
                        c_name.as_ptr(),
                        MPV_FORMAT_NODE,
                        (&mut node as *mut mpv_node).cast(),
                    )
                };
                inner.api.check(code)?;
                let val = unsafe { mpv_node_to_json(&node) };
                unsafe { (inner.api.free_node_contents)(&mut node) };
                Ok(val)
            }
            MpvClientBackend::Subprocess(sub) => {
                self.subprocess_command_sync(sub, serde_json::json!(["get_property", name]))
            }
        }
    }

    pub fn get_property_string(&self, name: &str) -> Result<Option<String>> {
        match &self.backend {
            MpvClientBackend::LibMpv(inner) => {
                let _sync = crate::dx_bridge::perf::SyncCall::start("get_property_string", name);
                let c_name = to_cstring(name)?;
                let ptr = unsafe { (inner.api.get_property_string)(inner.handle, c_name.as_ptr()) };
                if ptr.is_null() {
                    return Ok(None);
                }
                let s = unsafe { CStr::from_ptr(ptr) }
                    .to_string_lossy()
                    .into_owned();
                unsafe { (inner.api.free)(ptr.cast()) };
                Ok(Some(s))
            }
            MpvClientBackend::Subprocess(sub) => {
                match self
                    .subprocess_command_sync(sub, serde_json::json!(["get_property_string", name]))
                {
                    Ok(Value::Null) => Ok(None),
                    Ok(Value::String(s)) => Ok(Some(s)),
                    Ok(other) => Ok(Some(other.to_string())),
                    Err(_) => Ok(None),
                }
            }
        }
    }
}
