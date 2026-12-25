//! OpenVINO's CPU part through OpenVINO's own C API, for the raw denoise models on processors that
//! ONNX Runtime's OpenVINO plugin refuses (everything not made by Intel, #858). It uses the same
//! verified libraries as the plugin plus `libopenvino_c.so`, loaded when the first model needs it.
//! Declarations: openvino/c/*.h of OpenVINO 2026.5.1.
use anyhow::{Context, Result, bail, ensure};
use libloading::Library;
use ort::value::{PrimitiveTensorElementType, TensorElementType};
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    path::Path,
    ptr::{self, NonNull},
    sync::OnceLock,
};

const LIBRARY: &str = "libopenvino_c.so.2651";
/// `ov_status_e`: success, and `ov_infer_request_wait_for` running into its timeout.
const OK: c_int = 0;
const RESULT_NOT_READY: c_int = -9;
/// How often a running tile looks for a cancel, in milliseconds. It returns at once when done.
const CANCEL_POLL: i64 = 5;

type Object = *mut c_void;
type Free = unsafe extern "C" fn(Object);

/// `ov_shape_t`
#[repr(C)]
#[derive(Clone, Copy)]
struct Shape {
    rank: i64,
    dims: *mut i64,
}

/// `ov_property_t`; every value used here is a string.
#[repr(C)]
struct Property {
    key: *const c_char,
    value: *const c_char,
}

macro_rules! c_api {
    ($($name:ident($($argument:ty),*) $(-> $result:ty)?;)*) => {
        struct Api { $($name: unsafe extern "C" fn($($argument),*) $(-> $result)?,)* }

        impl Api {
            /// # Safety
            /// `library` must be the pinned OpenVINO C library, whose headers these types copy.
            unsafe fn load(library: &'static Library) -> Result<Self, libloading::Error> {
                Ok(Self { $($name: *unsafe { library.get(stringify!($name)) }?,)* })
            }
        }
    };
}

c_api! {
    ov_get_last_err_msg() -> *const c_char;
    ov_free(*const c_char);
    ov_core_create(*mut Object) -> c_int;
    ov_core_free(Object);
    ov_core_compile_model_from_file_props(Object, *const c_char, *const c_char, usize, *const Property, *mut Object) -> c_int;
    ov_compiled_model_create_infer_request(Object, *mut Object) -> c_int;
    ov_compiled_model_free(Object);
    ov_infer_request_set_input_tensor_by_index(Object, usize, Object) -> c_int;
    ov_infer_request_get_output_tensor_by_index(Object, usize, *mut Object) -> c_int;
    ov_infer_request_start_async(Object) -> c_int;
    ov_infer_request_wait_for(Object, i64) -> c_int;
    ov_infer_request_cancel(Object) -> c_int;
    ov_infer_request_free(Object);
    ov_tensor_create(c_int, Shape, *mut Object) -> c_int;
    ov_tensor_data(Object, *mut Object) -> c_int;
    ov_tensor_get_byte_size(Object, *mut usize) -> c_int;
    ov_tensor_get_element_type(Object, *mut c_int) -> c_int;
    ov_tensor_get_shape(Object, *mut Shape) -> c_int;
    ov_tensor_free(Object);
    ov_shape_free(*mut Shape) -> c_int;
}

/// An OpenVINO object this side owns, released once with the function that belongs to its kind.
struct Handle {
    object: NonNull<c_void>,
    free: Free,
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: `Api::create` paired the object with its own release function, and nothing else
        // releases it. The library stays loaded for the life of the process.
        unsafe { (self.free)(self.object.as_ptr()) }
    }
}

impl Handle {
    fn get(&self) -> Object {
        self.object.as_ptr()
    }
}

impl Api {
    fn check(&self, status: c_int) -> Result<()> {
        if status == OK {
            return Ok(());
        }
        // SAFETY: returns null or a C string made for this call, released with OpenVINO's own function.
        let message = unsafe {
            let text = (self.ov_get_last_err_msg)();
            if text.is_null() {
                String::new()
            } else {
                let message = CStr::from_ptr(text).to_string_lossy().trim().to_string();
                (self.ov_free)(text);
                message
            }
        };
        bail!("OpenVINO error {status}: {message}")
    }

    fn create(&self, free: Free, make: impl FnOnce(*mut Object) -> c_int) -> Result<Handle> {
        let mut object = ptr::null_mut();
        self.check(make(&mut object))?;
        let object = NonNull::new(object).context("OpenVINO returned no object")?;
        Ok(Handle { object, free })
    }

    /// The memory of `tensor` and its size in bytes. Valid as long as the tensor is.
    fn memory(&self, tensor: &Handle) -> Result<(*mut u8, usize)> {
        let (mut data, mut bytes) = (ptr::null_mut(), 0);
        // SAFETY: a live tensor and two valid places to write to.
        unsafe {
            self.check((self.ov_tensor_data)(tensor.get(), &mut data))?;
            self.check((self.ov_tensor_get_byte_size)(tensor.get(), &mut bytes))?;
        }
        ensure!(!data.is_null(), "OpenVINO returned a tensor without memory");
        Ok((data.cast(), bytes))
    }

    fn shape(&self, tensor: &Handle) -> Result<Vec<i64>> {
        let mut shape = Shape {
            rank: 0,
            dims: ptr::null_mut(),
        };
        // SAFETY: OpenVINO allocates `dims` with `rank` entries; they are copied, then released
        // with its own function.
        unsafe {
            self.check((self.ov_tensor_get_shape)(tensor.get(), &mut shape))?;
            let dims = if shape.dims.is_null() || shape.rank <= 0 {
                Vec::new()
            } else {
                std::slice::from_raw_parts(shape.dims, shape.rank as usize).to_vec()
            };
            (self.ov_shape_free)(&mut shape);
            Ok(dims)
        }
    }
}

/// Loads the C library once. `folder` holds the files `openvino_runtime` has verified.
fn api(folder: &Path) -> Result<&'static Api> {
    static API: OnceLock<Result<Api, String>> = OnceLock::new();
    API.get_or_init(|| {
        // SAFETY: a checksum-pinned library; its functions match the declarations above. It is
        // never unloaded, because OpenVINO's worker threads may outlive any session.
        unsafe {
            Library::new(folder.join(LIBRARY))
                .and_then(|library| Api::load(Box::leak(Box::new(library))))
                .map_err(|error| format!("{LIBRARY}: {error}"))
        }
    })
    .as_ref()
    .map_err(|error| anyhow::anyhow!("{error}"))
}

/// `ov_element_type_e`
fn element_type<T: PrimitiveTensorElementType>() -> Result<c_int> {
    Ok(match T::into_tensor_element_type() {
        TensorElementType::Float16 => 3,
        TensorElementType::Float32 => 4,
        other => bail!("OpenVINO is not used for {other} tensors"),
    })
}

/// One compiled model. Fields drop in this order: the request, the model, then the core.
pub(crate) struct Session {
    api: &'static Api,
    request: Handle,
    _model: Handle,
    _core: Handle,
}

// SAFETY: OpenVINO objects are not tied to a thread, and `&mut self` keeps calls one at a time.
unsafe impl Send for Session {}

impl Session {
    pub(crate) fn new(folder: &Path, model: &Path, threads: usize) -> Result<Self> {
        let api = api(folder)?;
        let path = CString::new(model.as_os_str().as_encoded_bytes())?;
        let threads = CString::new(threads.to_string())?;
        // Without the last one OpenVINO calculates in bf16 on processors that have it: other
        // results, off by up to 1% for Okeinla.
        let properties = [
            (c"INFERENCE_NUM_THREADS", threads.as_c_str()),
            (c"NUM_STREAMS", c"1"),
            (c"INFERENCE_PRECISION_HINT", c"f32"),
        ]
        .map(|(key, value)| Property {
            key: key.as_ptr(),
            value: value.as_ptr(),
        });
        // SAFETY: every pointer is a live handle, a C string or an array that outlives the call.
        unsafe {
            let core = api.create(api.ov_core_free, |out| (api.ov_core_create)(out))?;
            let model = api.create(api.ov_compiled_model_free, |out| {
                (api.ov_core_compile_model_from_file_props)(
                    core.get(),
                    path.as_ptr(),
                    c"CPU".as_ptr(),
                    properties.len(),
                    properties.as_ptr(),
                    out,
                )
            })?;
            let request = api.create(api.ov_infer_request_free, |out| {
                (api.ov_compiled_model_create_infer_request)(model.get(), out)
            })?;
            Ok(Self {
                api,
                request,
                _model: model,
                _core: core,
            })
        }
    }

    fn set_input<T: PrimitiveTensorElementType>(
        &mut self,
        index: usize,
        dims: &[usize],
        values: &[T],
    ) -> Result<()> {
        let api = self.api;
        let kind = element_type::<T>()?;
        let mut dims: Vec<i64> = dims.iter().map(|&n| n as i64).collect();
        let shape = Shape {
            rank: dims.len() as i64,
            dims: dims.as_mut_ptr(),
        };
        // SAFETY: OpenVINO copies the shape. The tensor's memory is its own, so `values` need not
        // outlive this call; the request keeps its own reference to the tensor.
        unsafe {
            let tensor = api.create(api.ov_tensor_free, |out| {
                (api.ov_tensor_create)(kind, shape, out)
            })?;
            let (memory, bytes) = api.memory(&tensor)?;
            ensure!(bytes == size_of_val(values), "Wrong OpenVINO input size");
            ptr::copy_nonoverlapping(values.as_ptr().cast(), memory, bytes);
            api.check((api.ov_infer_request_set_input_tensor_by_index)(
                self.request.get(),
                index,
                tensor.get(),
            ))
        }
    }

    /// Runs the model on `inputs` (shape and values, in the model's order) and returns its first
    /// output. A cancel stops it in the middle of a tile and is an error.
    pub(crate) fn run<T: PrimitiveTensorElementType + Copy>(
        &mut self,
        inputs: &[(Vec<usize>, Vec<T>)],
        cancelled: impl Fn() -> bool,
    ) -> Result<(Vec<i64>, Vec<T>)> {
        for (index, (dims, values)) in inputs.iter().enumerate() {
            self.set_input(index, dims, values)?;
        }
        let api = self.api;
        let request = self.request.get();
        // SAFETY: the request is live. This returns only when it is idle again: every status
        // except "not ready" means the inference has ended.
        unsafe {
            api.check((api.ov_infer_request_start_async)(request))?;
            loop {
                match (api.ov_infer_request_wait_for)(request, CANCEL_POLL) {
                    RESULT_NOT_READY => {
                        if cancelled() {
                            (api.ov_infer_request_cancel)(request);
                        }
                    }
                    status => break api.check(status)?,
                }
            }
        }
        self.output()
    }

    fn output<T: PrimitiveTensorElementType + Copy>(&self) -> Result<(Vec<i64>, Vec<T>)> {
        let api = self.api;
        // SAFETY: the request is live and idle.
        let tensor = api.create(api.ov_tensor_free, |out| unsafe {
            (api.ov_infer_request_get_output_tensor_by_index)(self.request.get(), 0, out)
        })?;
        let mut kind = -1;
        // SAFETY: a live tensor and a valid place to write to.
        api.check(unsafe { (api.ov_tensor_get_element_type)(tensor.get(), &mut kind) })?;
        ensure!(
            kind == element_type::<T>()?,
            "Unexpected OpenVINO output type"
        );
        let shape = api.shape(&tensor)?;
        let (memory, bytes) = api.memory(&tensor)?;
        let count = shape.iter().product::<i64>() as usize;
        ensure!(
            bytes == count * size_of::<T>(),
            "Wrong OpenVINO output size"
        );
        let mut values = Vec::<T>::with_capacity(count);
        // SAFETY: `memory` holds `bytes` initialised bytes of `T` and `values` has room for them.
        unsafe {
            ptr::copy_nonoverlapping(memory, values.as_mut_ptr().cast::<u8>(), bytes);
            values.set_len(count);
        }
        Ok((shape, values))
    }
}
