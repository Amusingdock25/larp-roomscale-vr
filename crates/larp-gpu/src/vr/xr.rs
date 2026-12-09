//! VR: OpenXR through Proton's `wineopenxr.dll`, loaded as the runtime
//! itself (no Windows loader DLL). `VICTORY_VR_XR=1` (diag builds): phase A,
//! on a thread of its own at the first present: negotiate, list the runtime's
//! extensions, make an instance with `XR_KHR_D3D12_enable`, find the HMD, its
//! two views and the adapter it wants; everything logged as `VICTORY_VR_XR`.
//! Without a runtime reachable from the sandbox this fails, logged, and the
//! game runs on. Hand-written declarations of the OpenXR 1.0 C API (only what
//! is used here), so no new crate is pulled in.
#![allow(non_snake_case, clippy::upper_case_acronyms)]

use std::ffi::{CStr, c_char, c_void};

type XrResult = i32;
type Instance = u64;
type SystemId = u64;
type PFN = Option<unsafe extern "system" fn()>;
type GetProc = unsafe extern "system" fn(Instance, *const c_char, *mut PFN) -> XrResult;

const fn version(major: u64, minor: u64, patch: u64) -> u64 {
    (major << 48) | (minor << 32) | patch
}

#[repr(C)]
struct NegotiateLoaderInfo {
    struct_type: u32,
    struct_version: u32,
    struct_size: usize,
    min_interface_version: u32,
    max_interface_version: u32,
    min_api_version: u64,
    max_api_version: u64,
}

#[repr(C)]
struct NegotiateRuntimeRequest {
    struct_type: u32,
    struct_version: u32,
    struct_size: usize,
    runtime_interface_version: u32,
    runtime_api_version: u64,
    get_instance_proc_addr: Option<GetProc>,
}

#[repr(C)]
struct ExtensionProperties {
    ty: u32,
    next: *mut c_void,
    name: [c_char; 128],
    version: u32,
}

#[repr(C)]
struct ApplicationInfo {
    application_name: [c_char; 128],
    application_version: u32,
    engine_name: [c_char; 128],
    engine_version: u32,
    api_version: u64,
}

#[repr(C)]
struct InstanceCreateInfo {
    ty: u32,
    next: *const c_void,
    create_flags: u64,
    application_info: ApplicationInfo,
    enabled_api_layer_count: u32,
    enabled_api_layer_names: *const *const c_char,
    enabled_extension_count: u32,
    enabled_extension_names: *const *const c_char,
}

#[repr(C)]
struct SystemGetInfo {
    ty: u32,
    next: *const c_void,
    form_factor: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct ViewConfigurationView {
    ty: u32,
    next: usize,
    recommended_width: u32,
    max_width: u32,
    recommended_height: u32,
    max_height: u32,
    recommended_samples: u32,
    max_samples: u32,
}

#[repr(C)]
struct GraphicsRequirementsD3D12 {
    ty: u32,
    next: *mut c_void,
    luid_low: u32,
    luid_high: i32,
    min_feature_level: i32,
}

const TYPE_EXTENSION_PROPERTIES: u32 = 2;
const TYPE_INSTANCE_CREATE_INFO: u32 = 3;
const TYPE_SYSTEM_GET_INFO: u32 = 4;
const TYPE_VIEW_CONFIGURATION_VIEW: u32 = 41;
const TYPE_GRAPHICS_REQUIREMENTS_D3D12_KHR: u32 = 1_000_028_002;
const FORM_FACTOR_HEAD_MOUNTED_DISPLAY: u32 = 1;
const VIEW_CONFIGURATION_PRIMARY_STEREO: u32 = 2;
const D3D12_EXT: &CStr = c"XR_KHR_D3D12_enable";

fn name<const N: usize>(s: &str) -> [c_char; N] {
    let mut out = [0 as c_char; N];
    for (o, b) in out.iter_mut().zip(s.bytes().take(N - 1)) {
        *o = b as c_char;
    }
    out
}

/// Starts phase A once, on its own thread (`VICTORY_VR_XR=1`).
pub(crate) fn presented() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static DONE: AtomicBool = AtomicBool::new(false);
    if std::env::var_os("VICTORY_VR_XR").is_none_or(|v| v != "1")
        || DONE.swap(true, Ordering::Relaxed)
    {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("victory-xr".into())
        .spawn(|| match phase_a() {
            Ok(()) => tracing::info!("VICTORY_VR_XR: phase A done (instance, system, views)"),
            Err(why) => tracing::warn!(%why, "VICTORY_VR_XR: stopped"),
        });
}

/// wineopenxr only starts once `HKCU\Software\Wine\VR` says `state=1` and holds the host
/// runtime's Vulkan needs. Under Steam, Proton's `steam.exe` helper writes these (vrclient
/// `vrclient_init_registry` -> wineopenxr's own `wineopenxr_init_registry`, which asks the host
/// OpenXR runtime). We run without that helper, so do the same here: volatile key (gone at
/// wineserver exit, as Proton makes it), wineopenxr fills it from the host runtime (our Monado,
/// `XR_RUNTIME_JSON` set by the sandbox), then `state=1`.
fn init_registry(module: windows_sys::Win32::Foundation::HMODULE) -> Result<(), String> {
    use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_ALL_ACCESS, REG_DWORD, REG_OPTION_VOLATILE, RegCloseKey,
        RegCreateKeyExW, RegQueryValueExW, RegSetValueExW,
    };
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let mut key: HKEY = std::ptr::null_mut();
    let mut disposition = 0u32;
    // SAFETY: plain registry calls on a key we open and close here.
    let r = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            wide("Software\\Wine\\VR").as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_VOLATILE,
            KEY_ALL_ACCESS,
            std::ptr::null(),
            &mut key,
            &mut disposition,
        )
    };
    if r != 0 {
        return Err(format!("HKCU\\Software\\Wine\\VR not created: {r}"));
    }
    let dword = |name: &str| -> Option<u32> {
        let (mut v, mut size, mut ty) = (0u32, 4u32, 0u32);
        // SAFETY: a DWORD-sized out buffer.
        let r = unsafe {
            RegQueryValueExW(
                key,
                wide(name).as_ptr(),
                std::ptr::null(),
                &mut ty,
                (&raw mut v).cast(),
                &mut size,
            )
        };
        (r == 0 && ty == REG_DWORD).then_some(v)
    };
    let result = (|| {
        if dword("state") == Some(1) {
            return Ok("already set".to_string());
        }
        // SAFETY: wineopenxr's (private) export, `BOOL CDECL wineopenxr_init_registry(void)`.
        let init = unsafe { GetProcAddress(module, c"wineopenxr_init_registry".as_ptr().cast()) }
            .ok_or("wineopenxr.dll has no wineopenxr_init_registry")?;
        let init: unsafe extern "C" fn() -> i32 = unsafe { std::mem::transmute(init) };
        unsafe { init() };
        if dword("openxr_vulkan_device_vid").is_none() {
            return Err(
                "the host OpenXR runtime did not answer (no Monado socket in the sandbox? \
                        start vr-mod/tools/vr.sh before VR=1 vr-mod/tools/run.sh)"
                    .to_string(),
            );
        }
        let one = 1u32;
        // SAFETY: a DWORD value from a local.
        unsafe {
            RegSetValueExW(
                key,
                wide("state").as_ptr(),
                0,
                REG_DWORD,
                (&raw const one).cast(),
                4,
            )
        };
        Ok(format!(
            "host runtime answered, GPU {:04x}:{:04x}",
            dword("openxr_vulkan_device_vid").unwrap_or(0),
            dword("openxr_vulkan_device_pid").unwrap_or(0)
        ))
    })();
    // SAFETY: the key opened above.
    unsafe { RegCloseKey(key) };
    let how = result?;
    tracing::info!("VICTORY_VR_XR: Wine VR registry ready ({how})");
    Ok(())
}

fn phase_a() -> Result<(), String> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    let path: Vec<u16> = "wineopenxr.dll".encode_utf16().chain(Some(0)).collect();
    // SAFETY: loading Proton's OpenXR runtime DLL; its negotiation entry point.
    let module = unsafe { LoadLibraryW(path.as_ptr()) };
    if module.is_null() {
        return Err("wineopenxr.dll not loaded (not a Proton prefix?)".into());
    }
    init_registry(module)?;
    let negotiate =
        unsafe { GetProcAddress(module, c"xrNegotiateLoaderRuntimeInterface".as_ptr().cast()) }
            .ok_or("wineopenxr.dll has no xrNegotiateLoaderRuntimeInterface")?;
    let negotiate: unsafe extern "system" fn(
        *const NegotiateLoaderInfo,
        *mut NegotiateRuntimeRequest,
    ) -> XrResult = unsafe { std::mem::transmute(negotiate) };
    let info = NegotiateLoaderInfo {
        struct_type: 1,
        struct_version: 1,
        struct_size: size_of::<NegotiateLoaderInfo>(),
        min_interface_version: 1,
        max_interface_version: 1,
        min_api_version: version(1, 0, 0),
        max_api_version: version(1, 1, 0x3ff),
    };
    let mut request = NegotiateRuntimeRequest {
        struct_type: 3,
        struct_version: 1,
        struct_size: size_of::<NegotiateRuntimeRequest>(),
        runtime_interface_version: 0,
        runtime_api_version: 0,
        get_instance_proc_addr: None,
    };
    // SAFETY: both structs laid out as the OpenXR loader interface says.
    let r = unsafe { negotiate(&info, &mut request) };
    let gipa = request
        .get_instance_proc_addr
        .filter(|_| r >= 0)
        .ok_or(format!("negotiation failed: XrResult {r}"))?;
    tracing::info!(
        interface = request.runtime_interface_version,
        api = format_args!(
            "{}.{}.{}",
            request.runtime_api_version >> 48,
            (request.runtime_api_version >> 32) & 0xffff,
            request.runtime_api_version & 0xffff_ffff
        ),
        "VICTORY_VR_XR: runtime negotiated (wineopenxr)"
    );
    let get = |instance: Instance, n: &CStr| -> Result<unsafe extern "system" fn(), String> {
        let mut f: PFN = None;
        // SAFETY: the runtime's xrGetInstanceProcAddr.
        let r = unsafe { gipa(instance, n.as_ptr(), &mut f) };
        f.filter(|_| r >= 0).ok_or(format!("{n:?}: XrResult {r}"))
    };
    // Extensions.
    let enumerate: unsafe extern "system" fn(
        *const c_char,
        u32,
        *mut u32,
        *mut ExtensionProperties,
    ) -> XrResult =
        unsafe { std::mem::transmute(get(0, c"xrEnumerateInstanceExtensionProperties")?) };
    let mut count = 0;
    let r = unsafe { enumerate(std::ptr::null(), 0, &mut count, std::ptr::null_mut()) };
    if r < 0 {
        return Err(format!(
            "xrEnumerateInstanceExtensionProperties: XrResult {r} (no runtime reachable?)"
        ));
    }
    let mut props: Vec<ExtensionProperties> = (0..count)
        .map(|_| ExtensionProperties {
            ty: TYPE_EXTENSION_PROPERTIES,
            next: std::ptr::null_mut(),
            name: [0; 128],
            version: 0,
        })
        .collect();
    let r = unsafe { enumerate(std::ptr::null(), count, &mut count, props.as_mut_ptr()) };
    if r < 0 {
        return Err(format!(
            "xrEnumerateInstanceExtensionProperties (2): XrResult {r}"
        ));
    }
    let names: Vec<String> = props
        .iter()
        .map(|p| {
            unsafe { CStr::from_ptr(p.name.as_ptr()) }
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    tracing::info!(
        count,
        extensions = names.join(" "),
        "VICTORY_VR_XR: runtime extensions"
    );
    if !names.iter().any(|n| n.as_bytes() == D3D12_EXT.to_bytes()) {
        return Err("the runtime has no XR_KHR_D3D12_enable".into());
    }
    // Instance.
    let create: unsafe extern "system" fn(*const InstanceCreateInfo, *mut Instance) -> XrResult =
        unsafe { std::mem::transmute(get(0, c"xrCreateInstance")?) };
    // Session 28: XR_EXT_hand_tracking when offered (Monado's SteamVR Lighthouse driver turns the Index's finger
    // tracking into it): the drawn hands follow the real fingers.
    let hand_ext = names.iter().any(|n| n == "XR_EXT_hand_tracking")
        && std::env::var("VICTORY_VR_HAND_TRACKING").map_or(true, |v| v != "0");
    HAND_EXT.store(hand_ext, std::sync::atomic::Ordering::Relaxed);
    let mut exts = vec![D3D12_EXT.as_ptr()];
    if hand_ext {
        exts.push(c"XR_EXT_hand_tracking".as_ptr());
    }
    let ci = InstanceCreateInfo {
        ty: TYPE_INSTANCE_CREATE_INFO,
        next: std::ptr::null(),
        create_flags: 0,
        application_info: ApplicationInfo {
            application_name: name("victory-vr"),
            application_version: 1,
            engine_name: name("victory"),
            engine_version: 1,
            api_version: version(1, 0, 0),
        },
        enabled_api_layer_count: 0,
        enabled_api_layer_names: std::ptr::null(),
        enabled_extension_count: exts.len() as u32,
        enabled_extension_names: exts.as_ptr(),
    };
    let mut instance: Instance = 0;
    let r = unsafe { create(&ci, &mut instance) };
    if r < 0 {
        return Err(format!("xrCreateInstance: XrResult {r}"));
    }
    tracing::info!(
        instance = format_args!("{instance:#x}"),
        "VICTORY_VR_XR: instance made"
    );
    // The HMD.
    let get_system: unsafe extern "system" fn(
        Instance,
        *const SystemGetInfo,
        *mut SystemId,
    ) -> XrResult = unsafe { std::mem::transmute(get(instance, c"xrGetSystem")?) };
    let mut system: SystemId = 0;
    let gi = SystemGetInfo {
        ty: TYPE_SYSTEM_GET_INFO,
        next: std::ptr::null(),
        form_factor: FORM_FACTOR_HEAD_MOUNTED_DISPLAY,
    };
    let r = unsafe { get_system(instance, &gi, &mut system) };
    if r < 0 {
        return Err(format!(
            "xrGetSystem(HMD): XrResult {r} (-50 = form factor unavailable: no headset/simulated HMD)"
        ));
    }
    // Its two views.
    let views_of: unsafe extern "system" fn(
        Instance,
        SystemId,
        u32,
        u32,
        *mut u32,
        *mut ViewConfigurationView,
    ) -> XrResult =
        unsafe { std::mem::transmute(get(instance, c"xrEnumerateViewConfigurationViews")?) };
    let mut n = 0;
    let mut views = [ViewConfigurationView {
        ty: TYPE_VIEW_CONFIGURATION_VIEW,
        ..Default::default()
    }; 2];
    let r = unsafe {
        views_of(
            instance,
            system,
            VIEW_CONFIGURATION_PRIMARY_STEREO,
            2,
            &mut n,
            views.as_mut_ptr(),
        )
    };
    if r < 0 {
        return Err(format!("xrEnumerateViewConfigurationViews: XrResult {r}"));
    }
    tracing::info!(system, views = n, left = ?(views[0].recommended_width, views[0].recommended_height), right = ?(views[1].recommended_width, views[1].recommended_height), "VICTORY_VR_XR: HMD found");
    // The adapter it wants.
    let reqs: unsafe extern "system" fn(
        Instance,
        SystemId,
        *mut GraphicsRequirementsD3D12,
    ) -> XrResult =
        unsafe { std::mem::transmute(get(instance, c"xrGetD3D12GraphicsRequirementsKHR")?) };
    let mut g = GraphicsRequirementsD3D12 {
        ty: TYPE_GRAPHICS_REQUIREMENTS_D3D12_KHR,
        next: std::ptr::null_mut(),
        luid_low: 0,
        luid_high: 0,
        min_feature_level: 0,
    };
    let r = unsafe { reqs(instance, system, &mut g) };
    if r < 0 {
        return Err(format!("xrGetD3D12GraphicsRequirementsKHR: XrResult {r}"));
    }
    tracing::info!(
        luid = format_args!("{:08x}:{:08x}", g.luid_high, g.luid_low),
        min_feature_level = format_args!("{:#x}", g.min_feature_level),
        "VICTORY_VR_XR: D3D12 requirements"
    );
    *lock() = Some(Xr {
        gipa,
        instance,
        system,
        views,
        session: 0,
        space: 0,
        stage: 0,
        running: false,
        failed: false,
        rendered: [None; 2],
        chains: Vec::new(),
        frame: None,
    });
    ACTIVE.store(true, std::sync::atomic::Ordering::Relaxed);
    Ok(())
}

// ---- Phase B: session, swapchains, frames (on the XR thread, below) ----

const TYPE_VIEW_LOCATE_INFO: u32 = 6;
const TYPE_VIEW: u32 = 7;
const TYPE_SESSION_CREATE_INFO: u32 = 8;
const TYPE_SWAPCHAIN_CREATE_INFO: u32 = 9;
const TYPE_SESSION_BEGIN_INFO: u32 = 10;
const TYPE_VIEW_STATE: u32 = 11;
const TYPE_FRAME_END_INFO: u32 = 12;
const TYPE_EVENT_DATA_BUFFER: u32 = 16;
const TYPE_EVENT_DATA_SESSION_STATE_CHANGED: u32 = 18;
const TYPE_FRAME_WAIT_INFO: u32 = 33;
const TYPE_COMPOSITION_LAYER_PROJECTION: u32 = 35;
const TYPE_REFERENCE_SPACE_CREATE_INFO: u32 = 37;
const TYPE_FRAME_STATE: u32 = 44;
const TYPE_FRAME_BEGIN_INFO: u32 = 46;
const TYPE_COMPOSITION_LAYER_PROJECTION_VIEW: u32 = 48;
const TYPE_SWAPCHAIN_IMAGE_ACQUIRE_INFO: u32 = 55;
const TYPE_SWAPCHAIN_IMAGE_WAIT_INFO: u32 = 56;
const TYPE_SWAPCHAIN_IMAGE_RELEASE_INFO: u32 = 57;
const TYPE_GRAPHICS_BINDING_D3D12_KHR: u32 = 1_000_028_000;
const TYPE_SWAPCHAIN_IMAGE_D3D12_KHR: u32 = 1_000_028_001;
const REFERENCE_SPACE_LOCAL: u32 = 2;
const REFERENCE_SPACE_STAGE: u32 = 3;
/// The LOCAL origin's height above the floor, updated each frame (NaN until a stage space located it).
static FLOOR_Y: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x7fc0_0000);

/// The LOCAL origin's height above the floor (m), when the runtime has a stage space (s33 `ui` part 5: the height
/// calibration: the head's height above the floor = this + the head's LOCAL height).
pub(crate) fn floor_y() -> Option<f32> {
    let y = f32::from_bits(FLOOR_Y.load(std::sync::atomic::Ordering::Relaxed));
    y.is_finite().then_some(y)
}
const SESSION_READY: u32 = 2;
const SESSION_STOPPING: u32 = 6;
const SWAPCHAIN_USAGE_COLOR_ATTACHMENT: u64 = 0x1;
const SWAPCHAIN_USAGE_TRANSFER_DST: u64 = 0x40;
const BLEND_OPAQUE: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Posef {
    /// x, y, z, w.
    pub(crate) orientation: [f32; 4],
    pub(crate) position: [f32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct Fovf {
    left: f32,
    right: f32,
    up: f32,
    down: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct View {
    ty: u32,
    next: usize,
    pose: Posef,
    fov: Fovf,
}

#[repr(C)]
struct SwapchainImageD3D12 {
    ty: u32,
    next: usize,
    texture: *mut c_void,
}

#[repr(C)]
struct CompositionLayerProjectionView {
    ty: u32,
    next: usize,
    pose: Posef,
    fov: Fovf,
    swapchain: u64,
    rect: [i32; 4],
    array_index: u32,
}

#[repr(C)]
struct CompositionLayerProjection {
    ty: u32,
    next: usize,
    flags: u64,
    space: u64,
    count: u32,
    views: *const CompositionLayerProjectionView,
}

/// One eye's swapchain: handle, its images, size, the image acquired now.
struct Chain {
    handle: u64,
    images: Vec<windows::Win32::Graphics::Direct3D12::ID3D12Resource>,
    width: u32,
    height: u32,
    acquired: Option<u32>,
    /// An image was released (a layer may show the last released image).
    released: bool,
}

/// A frame begun: its display time, the views located for it, whether to render.
struct Frame {
    time: i64,
    views: [View; 2],
    render: bool,
}

struct Xr {
    gipa: GetProc,
    instance: Instance,
    system: SystemId,
    views: [ViewConfigurationView; 2],
    session: u64,
    space: u64,
    /// s33 `ui` part 5: the STAGE space (the floor), 0 when the runtime has none (the height calibration then says so).
    stage: u64,
    running: bool,
    failed: bool,
    chains: Vec<Chain>,
    frame: Option<Frame>,
    /// The poses the images now in the swapchains were rendered with (the layer reports these,
    /// so the runtime reprojects each eye from where it was really drawn).
    rendered: [Option<Posef>; 2],
}
// SAFETY: OpenXR handles and the runtime's entry point, used under the lock.
unsafe impl Send for Xr {}

static XR: std::sync::Mutex<Option<Xr>> = std::sync::Mutex::new(None);

fn lock() -> std::sync::MutexGuard<'static, Option<Xr>> {
    XR.lock().unwrap_or_else(|e| e.into_inner())
}

/// The latest eye poses (LOCAL space), for the camera hook.
static POSES: std::sync::Mutex<Option<[Posef; 2]>> = std::sync::Mutex::new(None);

/// Eye `eye`'s latest pose from the headset, if a session runs.
pub(crate) fn eye_pose(eye: usize) -> Option<Posef> {
    POSES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .map(|p| p[eye])
}

/// The distance between the eyes (metres) from the latest located views.
pub(crate) fn ipd() -> Option<f32> {
    let p = (*POSES.lock().unwrap_or_else(|e| e.into_inner()))?;
    let d: f32 = (0..3).map(|i| (p[1].position[i] - p[0].position[i]).powi(2)).sum::<f32>().sqrt();
    (d > 0.01 && d < 0.2).then_some(d)
}

/// The head's pose between the eyes (depth stereo renders from there): the eyes' mean position,
/// the left eye's orientation (both eyes look the same way on the headsets we know).
pub(crate) fn centre_pose() -> Option<Posef> {
    let p = (*POSES.lock().unwrap_or_else(|e| e.into_inner()))?;
    Some(Posef {
        orientation: p[0].orientation,
        position: std::array::from_fn(|i| 0.5 * (p[0].position[i] + p[1].position[i])),
    })
}

/// Session 32 (checks without a headset): `VICTORY_VR_HEAD_PATH=<s>:<yaw>,<pitch>;..` (seconds since start; degrees,
/// yaw + left, pitch + up), the head turned along those keyframes (linear between them, held after the last), about the
/// point between the eyes. Unlike `VICTORY_VR_HEAD_TEST` (the title camera only) this turns the head pose itself, so
/// everything placed against the head (the interface panel, the theatre) sees it.
fn head_path(views: &mut [View; 2]) {
    static PATH: std::sync::OnceLock<Vec<(f32, f32, f32)>> = std::sync::OnceLock::new();
    let path = PATH.get_or_init(|| {
        std::env::var("VICTORY_VR_HEAD_PATH")
            .ok()
            .map(|v| {
                v.split(';')
                    .filter_map(|k| {
                        let (t, a) = k.split_once(':')?;
                        let (y, p) = a.split_once(',')?;
                        Some((t.trim().parse().ok()?, y.trim().parse().ok()?, p.trim().parse().ok()?))
                    })
                    .collect()
            })
            .unwrap_or_default()
    });
    if path.is_empty() {
        return;
    }
    let t = super::since_start();
    let (mut yaw, mut pitch) = (0.0f32, 0.0f32);
    for (i, &(t1, y1, p1)) in path.iter().enumerate() {
        if t < t1 {
            if i > 0 {
                let (t0, y0, p0) = path[i - 1];
                let k = ((t - t0) / (t1 - t0).max(1e-3)).clamp(0.0, 1.0);
                (yaw, pitch) = (y0 + (y1 - y0) * k, p0 + (p1 - p0) * k);
            }
            break;
        }
        (yaw, pitch) = (y1, p1);
    }
    let (sy, cy) = (yaw.to_radians() * 0.5).sin_cos();
    let (sp, cp) = (pitch.to_radians() * 0.5).sin_cos();
    let q = [cy * sp, sy * cp, -sy * sp, cy * cp];
    let mul = |a: [f32; 4], b: [f32; 4]| {
        [
            a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
            a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
            a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
            a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
        ]
    };
    let c: [f32; 3] = std::array::from_fn(|i| 0.5 * (views[0].pose.position[i] + views[1].pose.position[i]));
    for v in views.iter_mut() {
        let d: [f32; 3] = std::array::from_fn(|i| v.pose.position[i] - c[i]);
        let d = rotate(q, d);
        v.pose.position = std::array::from_fn(|i| c[i] + d[i]);
        v.pose.orientation = mul(q, v.pose.orientation);
    }
}

/// Session 33 (body, checks without a headset): `VICTORY_VR_HEAD_POS_PATH=<s>:<dx>,<dy>,<dz>;..` (seconds since start;
/// metres in the tracked frame: x right, y up, z back, so a lean forward is -z) moves the head, both eyes alike, the way
/// a real lean or crouch does. Linear between keyframes, held after the last. Used by `tools/check/s33-body.sh lean`.
fn head_pos_path(views: &mut [View; 2]) {
    static PATH: std::sync::OnceLock<Vec<(f32, [f32; 3])>> = std::sync::OnceLock::new();
    let path = PATH.get_or_init(|| {
        std::env::var("VICTORY_VR_HEAD_POS_PATH")
            .ok()
            .map(|v| {
                v.split(';')
                    .filter_map(|k| {
                        let (t, a) = k.split_once(':')?;
                        let p: Vec<f32> = a.split(',').map(|x| x.trim().parse().ok()).collect::<Option<_>>()?;
                        if p.len() != 3 {
                            return None;
                        }
                        Some((t.trim().parse().ok()?, [p[0], p[1], p[2]]))
                    })
                    .collect()
            })
            .unwrap_or_default()
    });
    if path.is_empty() {
        return;
    }
    let t = super::since_start();
    let mut off = [0.0f32; 3];
    for (i, &(t1, p1)) in path.iter().enumerate() {
        if t < t1 {
            if i > 0 {
                let (t0, p0) = path[i - 1];
                let k = ((t - t0) / (t1 - t0).max(1e-3)).clamp(0.0, 1.0);
                off = std::array::from_fn(|j| p0[j] + (p1[j] - p0[j]) * k);
            }
            break;
        }
        off = p1;
    }
    for v in views.iter_mut() {
        v.pose.position = std::array::from_fn(|i| v.pose.position[i] + off[i]);
    }
}

/// `v` turned by the unit quaternion `q` (x, y, z, w).
pub(crate) fn rotate(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let c = |a: [f32; 3], b: [f32; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let u = [q[0], q[1], q[2]];
    let t = c(u, v);
    let t = [2.0 * t[0], 2.0 * t[1], 2.0 * t[2]];
    let w = c(u, t);
    [v[0] + q[3] * t[0] + w[0], v[1] + q[3] * t[1] + w[1], v[2] + q[3] * t[2] + w[2]]
}

/// The headset's vertical field of view (degrees, f32 bits; 0 = not known yet).
static HMD_VFOV: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// The vertical field of view (degrees, f32 bits) the title's camera rendered with last.
static GAME_VFOV: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// The size of the eye textures last copied (width, height).
static SOURCE: std::sync::Mutex<(u32, u32)> = std::sync::Mutex::new((0, 0));

/// The headset's vertical field of view in degrees, once a frame located the views.
pub(crate) fn hmd_vfov_deg() -> Option<f32> {
    let v = f32::from_bits(HMD_VFOV.load(std::sync::atomic::Ordering::Relaxed));
    (v > 1.0).then_some(v)
}

/// The camera hook reports the vertical field of view the title renders with.
pub(crate) fn set_game_vfov(deg: f32) {
    GAME_VFOV.store(deg.to_bits(), std::sync::atomic::Ordering::Relaxed);
}

/// The field of view the submitted image covers: the title's vertical FOV over the source
/// texture's height, cropped to the swapchain (centre crop), symmetric. So the runtime shows the
/// world at its true scale whatever the title's FOV. `None` until the title's FOV is known.
fn image_fov(chain_w: u32, chain_h: u32) -> Option<Fovf> {
    let v = f32::from_bits(GAME_VFOV.load(std::sync::atomic::Ordering::Relaxed));
    let (_, sh) = *SOURCE.lock().unwrap_or_else(|e| e.into_inner());
    if !(1.0..179.0).contains(&v) || sh == 0 {
        return None;
    }
    let t = (v.to_radians() / 2.0).tan();
    let up = (t * chain_h.min(sh) as f32 / sh as f32).atan();
    let right = (t * chain_w as f32 / sh as f32).atan();
    Some(Fovf {
        left: -right,
        right,
        up,
        down: -up,
    })
}

/// Phase A made an instance and nothing failed since. An atomic: the present thread must not
/// take the XR lock, which the XR thread holds while the runtime blocks it.
static ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether phase A made an instance (then presents keep eye textures).
pub(crate) fn active() -> bool {
    ACTIVE.load(std::sync::atomic::Ordering::Relaxed)
}

impl Xr {
    fn f<T: Copy>(&self, name: &CStr) -> Option<T> {
        let mut f: PFN = None;
        // SAFETY: the runtime's xrGetInstanceProcAddr.
        let r = unsafe { (self.gipa)(self.instance, name.as_ptr(), &mut f) };
        let f = f.filter(|_| r >= 0)?;
        debug_assert_eq!(size_of::<T>(), size_of::<usize>());
        // SAFETY: T is the function pointer type of `name`.
        Some(unsafe { std::mem::transmute_copy(&f) })
    }

    fn fail(&mut self, why: String) {
        tracing::warn!(%why, "VICTORY_VR_XR: phase B stopped");
        self.failed = true;
        ACTIVE.store(false, std::sync::atomic::Ordering::Relaxed);
    }

    /// Session and space, made once with our device and queue.
    fn session(
        &mut self,
        device: &windows::Win32::Graphics::Direct3D12::ID3D12Device,
        queue: &windows::Win32::Graphics::Direct3D12::ID3D12CommandQueue,
    ) -> Result<(), String> {
        use windows::core::Interface;
        #[repr(C)]
        struct Binding {
            ty: u32,
            next: usize,
            device: *mut c_void,
            queue: *mut c_void,
        }
        #[repr(C)]
        struct SessionCreateInfo {
            ty: u32,
            next: *const Binding,
            flags: u64,
            system: u64,
        }
        #[repr(C)]
        struct SpaceCreateInfo {
            ty: u32,
            next: usize,
            space_type: u32,
            pose: Posef,
        }
        let binding = Binding {
            ty: TYPE_GRAPHICS_BINDING_D3D12_KHR,
            next: 0,
            device: device.as_raw(),
            queue: queue.as_raw(),
        };
        let info = SessionCreateInfo {
            ty: TYPE_SESSION_CREATE_INFO,
            next: &binding,
            flags: 0,
            system: self.system,
        };
        let create: unsafe extern "system" fn(
            Instance,
            *const SessionCreateInfo,
            *mut u64,
        ) -> XrResult = self.f(c"xrCreateSession").ok_or("no xrCreateSession")?;
        let r = unsafe { create(self.instance, &info, &mut self.session) };
        if r < 0 {
            return Err(format!("xrCreateSession: XrResult {r}"));
        }
        let space: unsafe extern "system" fn(u64, *const SpaceCreateInfo, *mut u64) -> XrResult =
            self.f(c"xrCreateReferenceSpace")
                .ok_or("no xrCreateReferenceSpace")?;
        let si = SpaceCreateInfo {
            ty: TYPE_REFERENCE_SPACE_CREATE_INFO,
            next: 0,
            space_type: REFERENCE_SPACE_LOCAL,
            pose: Posef {
                orientation: [0.0, 0.0, 0.0, 1.0],
                position: [0.0; 3],
            },
        };
        let r = unsafe { space(self.session, &si, &mut self.space) };
        if r < 0 {
            return Err(format!("xrCreateReferenceSpace: XrResult {r}"));
        }
        // The floor (for the height calibration). Optional: a runtime without a stage space just has no calibration.
        let stage_info = SpaceCreateInfo {
            ty: TYPE_REFERENCE_SPACE_CREATE_INFO,
            next: 0,
            space_type: REFERENCE_SPACE_STAGE,
            pose: Posef {
                orientation: [0.0, 0.0, 0.0, 1.0],
                position: [0.0; 3],
            },
        };
        if unsafe { space(self.session, &stage_info, &mut self.stage) } < 0 {
            self.stage = 0;
        }
        tracing::info!(
            session = format_args!("{:#x}", self.session),
            stage = self.stage != 0,
            "VICTORY_VR_XR: session made (D3D12, our queue), LOCAL space (STAGE for the floor: see stage)"
        );
        Ok(())
    }

    /// One swapchain per eye in the presented texture's format and size
    /// (clamped to the runtime's maximum).
    fn chains(
        &mut self,
        desc: &windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DESC,
    ) -> Result<(), String> {
        use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
        use windows::core::Interface;
        #[repr(C)]
        struct SwapchainCreateInfo {
            ty: u32,
            next: usize,
            flags: u64,
            usage: u64,
            format: i64,
            samples: u32,
            width: u32,
            height: u32,
            faces: u32,
            array: u32,
            mips: u32,
        }
        let formats: unsafe extern "system" fn(u64, u32, *mut u32, *mut i64) -> XrResult = self
            .f(c"xrEnumerateSwapchainFormats")
            .ok_or("no xrEnumerateSwapchainFormats")?;
        let mut n = 0;
        unsafe { formats(self.session, 0, &mut n, std::ptr::null_mut()) };
        let mut list = vec![0i64; n as usize];
        let r = unsafe { formats(self.session, n, &mut n, list.as_mut_ptr()) };
        if r < 0 {
            return Err(format!("xrEnumerateSwapchainFormats: XrResult {r}"));
        }
        let format = i64::from(desc.Format.0);
        if !list.contains(&format) {
            return Err(format!(
                "the runtime has no swapchain format {format} (ours); it has {list:?}"
            ));
        }
        let create: unsafe extern "system" fn(
            u64,
            *const SwapchainCreateInfo,
            *mut u64,
        ) -> XrResult = self.f(c"xrCreateSwapchain").ok_or("no xrCreateSwapchain")?;
        let images: unsafe extern "system" fn(
            u64,
            u32,
            *mut u32,
            *mut SwapchainImageD3D12,
        ) -> XrResult = self
            .f(c"xrEnumerateSwapchainImages")
            .ok_or("no xrEnumerateSwapchainImages")?;
        for eye in 0..2 {
            let width = (desc.Width as u32).min(self.views[eye].max_width.max(1));
            let height = desc.Height.min(self.views[eye].max_height.max(1));
            let ci = SwapchainCreateInfo {
                ty: TYPE_SWAPCHAIN_CREATE_INFO,
                next: 0,
                flags: 0,
                usage: SWAPCHAIN_USAGE_COLOR_ATTACHMENT | SWAPCHAIN_USAGE_TRANSFER_DST,
                format,
                samples: 1,
                width,
                height,
                faces: 1,
                array: 1,
                mips: 1,
            };
            let mut handle = 0;
            let r = unsafe { create(self.session, &ci, &mut handle) };
            if r < 0 {
                return Err(format!("xrCreateSwapchain: XrResult {r}"));
            }
            let mut count = 0;
            unsafe { images(handle, 0, &mut count, std::ptr::null_mut()) };
            let mut raw: Vec<SwapchainImageD3D12> = (0..count)
                .map(|_| SwapchainImageD3D12 {
                    ty: TYPE_SWAPCHAIN_IMAGE_D3D12_KHR,
                    next: 0,
                    texture: std::ptr::null_mut(),
                })
                .collect();
            let r = unsafe { images(handle, count, &mut count, raw.as_mut_ptr()) };
            if r < 0 {
                return Err(format!("xrEnumerateSwapchainImages: XrResult {r}"));
            }
            let images = raw
                .iter()
                // SAFETY: the runtime's live D3D12 resources, kept by the swapchain.
                .filter_map(|i| unsafe { ID3D12Resource::from_raw_borrowed(&i.texture) }.cloned())
                .collect();
            self.chains.push(Chain {
                handle,
                images,
                width,
                height,
                acquired: None,
                released: false,
            });
        }
        tracing::info!(
            width = self.chains[0].width,
            height = self.chains[0].height,
            format,
            images = self.chains[0].images.len(),
            "VICTORY_VR_XR: a swapchain per eye"
        );
        Ok(())
    }

    /// Session state events: begin when ready, end when stopping.
    fn poll(&mut self) {
        #[repr(C)]
        struct EventBuffer {
            ty: u32,
            next: usize,
            varying: [u8; 4000],
        }
        #[repr(C)]
        struct StateChanged {
            ty: u32,
            next: usize,
            session: u64,
            state: u32,
            time: i64,
        }
        #[repr(C)]
        struct BeginInfo {
            ty: u32,
            next: usize,
            view_configuration: u32,
        }
        let Some(poll) = self
            .f::<unsafe extern "system" fn(Instance, *mut EventBuffer) -> XrResult>(c"xrPollEvent")
        else {
            return;
        };
        loop {
            let mut ev = EventBuffer {
                ty: TYPE_EVENT_DATA_BUFFER,
                next: 0,
                varying: [0; 4000],
            };
            // XR_SUCCESS (0) = an event; XR_EVENT_UNAVAILABLE (4) = none.
            if unsafe { poll(self.instance, &mut ev) } != 0 {
                return;
            }
            if ev.ty != TYPE_EVENT_DATA_SESSION_STATE_CHANGED {
                continue;
            }
            // SAFETY: the buffer holds that event.
            let changed = unsafe { &*(&ev as *const EventBuffer as *const StateChanged) };
            tracing::info!(state = changed.state, "VICTORY_VR_XR: session state");
            if changed.state == SESSION_READY {
                let begin: Option<unsafe extern "system" fn(u64, *const BeginInfo) -> XrResult> =
                    self.f(c"xrBeginSession");
                let info = BeginInfo {
                    ty: TYPE_SESSION_BEGIN_INFO,
                    next: 0,
                    view_configuration: VIEW_CONFIGURATION_PRIMARY_STEREO,
                };
                let r = begin.map_or(-1, |b| unsafe { b(self.session, &info) });
                self.running = r >= 0;
                tracing::info!(r, "VICTORY_VR_XR: session begun");
            } else if changed.state == SESSION_STOPPING {
                if let Some(end) =
                    self.f::<unsafe extern "system" fn(u64) -> XrResult>(c"xrEndSession")
                {
                    unsafe { end(self.session) };
                }
                self.running = false;
            }
        }
    }

    /// Wait for and begin a frame; locate the eyes; acquire the images if the runtime wants
    /// this frame rendered and `new_frame` says there is a new game frame to show.
    fn begin(&mut self, new_frame: impl FnOnce() -> bool) -> Result<(), String> {
        #[repr(C)]
        struct Plain {
            ty: u32,
            next: usize,
        }
        #[repr(C)]
        struct FrameState {
            ty: u32,
            next: usize,
            time: i64,
            period: i64,
            render: u32,
        }
        #[repr(C)]
        struct LocateInfo {
            ty: u32,
            next: usize,
            view_configuration: u32,
            time: i64,
            space: u64,
        }
        #[repr(C)]
        struct ViewState {
            ty: u32,
            next: usize,
            flags: u64,
        }
        #[repr(C)]
        struct WaitInfo {
            ty: u32,
            next: usize,
            timeout: i64,
        }
        let wait: unsafe extern "system" fn(u64, *const Plain, *mut FrameState) -> XrResult =
            self.f(c"xrWaitFrame").ok_or("no xrWaitFrame")?;
        let begin: unsafe extern "system" fn(u64, *const Plain) -> XrResult =
            self.f(c"xrBeginFrame").ok_or("no xrBeginFrame")?;
        let locate: unsafe extern "system" fn(
            u64,
            *const LocateInfo,
            *mut ViewState,
            u32,
            *mut u32,
            *mut View,
        ) -> XrResult = self.f(c"xrLocateViews").ok_or("no xrLocateViews")?;
        let acquire: unsafe extern "system" fn(u64, *const Plain, *mut u32) -> XrResult = self
            .f(c"xrAcquireSwapchainImage")
            .ok_or("no xrAcquireSwapchainImage")?;
        let wait_image: unsafe extern "system" fn(u64, *const WaitInfo) -> XrResult = self
            .f(c"xrWaitSwapchainImage")
            .ok_or("no xrWaitSwapchainImage")?;
        let mut state = FrameState {
            ty: TYPE_FRAME_STATE,
            next: 0,
            time: 0,
            period: 0,
            render: 0,
        };
        let t0 = std::time::Instant::now();
        let r = unsafe {
            wait(
                self.session,
                &Plain {
                    ty: TYPE_FRAME_WAIT_INFO,
                    next: 0,
                },
                &mut state,
            )
        };
        if r < 0 {
            return Err(format!("xrWaitFrame: XrResult {r}"));
        }
        let t1 = std::time::Instant::now();
        let r = unsafe {
            begin(
                self.session,
                &Plain {
                    ty: TYPE_FRAME_BEGIN_INFO,
                    next: 0,
                },
            )
        };
        if r < 0 {
            return Err(format!("xrBeginFrame: XrResult {r}"));
        }
        let t2 = std::time::Instant::now();
        let blank = View {
            ty: TYPE_VIEW,
            next: 0,
            pose: Posef::default(),
            fov: Fovf::default(),
        };
        let mut views = [blank; 2];
        let mut vs = ViewState {
            ty: TYPE_VIEW_STATE,
            next: 0,
            flags: 0,
        };
        let mut n = 0;
        let li = LocateInfo {
            ty: TYPE_VIEW_LOCATE_INFO,
            next: 0,
            view_configuration: VIEW_CONFIGURATION_PRIMARY_STEREO,
            time: state.time,
            space: self.space,
        };
        let r = unsafe { locate(self.session, &li, &mut vs, 2, &mut n, views.as_mut_ptr()) };
        {
            static LOGGED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            if LOGGED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 2 {
                let f = &views[0].fov;
                tracing::info!(r, n, flags = format_args!("{:#x}", vs.flags), left = f.left, right = f.right, up = f.up, down = f.down, pos = ?views[0].pose.position, "VICTORY_VR_XR: views located");
            }
        }
        if r >= 0 && n == 2 {
            head_path(&mut views);
            head_pos_path(&mut views);
            *POSES.lock().unwrap_or_else(|e| e.into_inner()) = Some([views[0].pose, views[1].pose]);
            if let Some(y) = self.floor_height(state.time) {
                FLOOR_Y.store(y.to_bits(), std::sync::atomic::Ordering::Relaxed);
            }
            let deg = |f: &Fovf| (f.up - f.down).to_degrees();
            HMD_VFOV.store(
                deg(&views[0].fov).max(deg(&views[1].fov)).to_bits(),
                std::sync::atomic::Ordering::Relaxed,
            );
        }
        let render = state.render != 0;
        if render && new_frame() {
            for chain in &mut self.chains {
                let mut index = 0;
                if unsafe {
                    acquire(
                        chain.handle,
                        &Plain {
                            ty: TYPE_SWAPCHAIN_IMAGE_ACQUIRE_INFO,
                            next: 0,
                        },
                        &mut index,
                    )
                } < 0
                {
                    return Err("xrAcquireSwapchainImage failed".into());
                }
                // Timeout: 100 ms in ns.
                if unsafe {
                    wait_image(
                        chain.handle,
                        &WaitInfo {
                            ty: TYPE_SWAPCHAIN_IMAGE_WAIT_INFO,
                            next: 0,
                            timeout: 100_000_000,
                        },
                    )
                } < 0
                {
                    return Err("xrWaitSwapchainImage failed".into());
                }
                chain.acquired = Some(index);
            }
        }
        let t3 = std::time::Instant::now();
        timing(0, t1 - t0);
        timing(1, t2 - t1);
        timing(2, t3 - t2);
        self.frame = Some(Frame {
            time: state.time,
            views,
            render,
        });
        Ok(())
    }
}

// ---- The XR thread: frames on a queue of its own ----
//
// xrEndFrame through wineopenxr locks the D3D12 queue of the session, and Monado's client (no
// exportable fence on vkd3d's device) then waits for that queue to go idle: on the game's queue
// that was 15.4 ms per frame on the present thread (Series X diag in-world 21 fps vs 28). So the
// session gets a direct queue of its own and all frame calls (wait, begin, locate, acquire,
// release, end) run on a thread of their own. GPU sync by fences:
//   game queue: present list (eye copies) -> Signal(presented, v)  -> job v for the XR thread
//   XR queue:   Wait(presented, v) -> copies eyes -> swapchain images -> Signal(copied, k)
//   game queue: before the next present list overwrites the eyes: Wait(copied, k)
// The XR thread runs at the headset's rate (xrWaitFrame); a display slot without a new game
// frame shows the last images again (a layer may use a swapchain's last released image).

type D3dDevice = windows::Win32::Graphics::Direct3D12::ID3D12Device;
type D3dQueue = windows::Win32::Graphics::Direct3D12::ID3D12CommandQueue;
type D3dResource = windows::Win32::Graphics::Direct3D12::ID3D12Resource;
type D3dFence = windows::Win32::Graphics::Direct3D12::ID3D12Fence;

/// D3D12 objects handed to the XR thread (D3D12 objects are free-threaded).
struct Sendable<T>(T);
// SAFETY: D3D12 devices, queues, fences and resources may be used from any thread.
unsafe impl<T> Send for Sendable<T> {}

/// A presented eye pair for the XR thread: on the game queue once `presented` reaches `ready`.
struct Job {
    ready: u64,
    eyes: [D3dResource; 2],
    poses: [Option<Posef>; 2],
}

struct Shared {
    /// The newest presented pair the XR thread has not taken.
    job: Option<Job>,
    /// The `copied` value the XR queue signals after its newest copies from the eyes.
    copying: u64,
}
static SHARED: std::sync::Mutex<Shared> = std::sync::Mutex::new(Shared {
    job: None,
    copying: 0,
});

fn shared() -> std::sync::MutexGuard<'static, Shared> {
    SHARED.lock().unwrap_or_else(|e| e.into_inner())
}

/// The present thread's side.
struct Game {
    presented: D3dFence,
    copied: D3dFence,
    value: u64,
    /// Eyes recorded into the present list now being built (posted at `submitted`).
    pending: Option<([D3dResource; 2], [Option<Posef>; 2])>,
}
static GAME: std::sync::Mutex<Option<Sendable<Game>>> = std::sync::Mutex::new(None);

/// At a present with eye textures (already copied in `list`, not yet sent): starts the XR thread
/// (once) and makes the game queue wait until the XR queue no longer reads the eyes.
pub(crate) fn record(
    device: &D3dDevice,
    queue: &D3dQueue,
    _list: &windows::Win32::Graphics::Direct3D12::ID3D12GraphicsCommandList,
    eyes: [&D3dResource; 2],
    desc: &windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DESC,
) {
    use windows::Win32::Graphics::Direct3D12::*;
    if !active() {
        return;
    }
    let mut game = GAME.lock().unwrap_or_else(|e| e.into_inner());
    if game.is_none() {
        // SAFETY: plain D3D12 object creation.
        let made = unsafe {
            (|| -> windows::core::Result<(D3dQueue, D3dFence, D3dFence)> {
                let xq: D3dQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                })?;
                Ok((
                    xq,
                    device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
                    device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
                ))
            })()
        };
        let (xq, presented, copied) = match made {
            Ok(m) => m,
            Err(e) => {
                if let Some(xr) = lock().as_mut() {
                    xr.fail(format!("no XR queue: {e}"));
                }
                return;
            }
        };
        let thread = Sendable((device.clone(), xq, presented.clone(), copied.clone(), *desc));
        let _ = std::thread::Builder::new()
            .name("victory-xr-frames".into())
            .spawn(move || {
                let Sendable((device, xq, presented, copied, desc)) = thread;
                frames(&device, &xq, &presented, &copied, &desc);
            });
        *game = Some(Sendable(Game {
            presented,
            copied,
            value: 0,
            pending: None,
        }));
    }
    let Some(Sendable(g)) = game.as_mut() else {
        return;
    };
    let mut s = shared();
    // A pair the XR thread did not take is superseded: never copied, so this list may overwrite it.
    s.job = None;
    // SAFETY: a queue wait on our fence.
    unsafe {
        let _ = queue.Wait(&g.copied, s.copying);
    }
    g.pending = Some(([eyes[0].clone(), eyes[1].clone()], super::cam::shown_poses()));
}

/// After the present's list is on `queue`: post its eyes to the XR thread.
pub(crate) fn submitted(queue: &D3dQueue) {
    let mut game = GAME.lock().unwrap_or_else(|e| e.into_inner());
    let Some(Sendable(g)) = game.as_mut() else {
        return;
    };
    let Some((eyes, poses)) = g.pending.take() else { return };
    g.value += 1;
    // SAFETY: a queue signal on our fence.
    if unsafe { queue.Signal(&g.presented, g.value) }.is_ok() {
        shared().job = Some(Job {
            ready: g.value,
            eyes,
            poses,
        });
    }
}

/// The XR thread: session, swapchains, then a frame per display slot.
fn frames(
    device: &D3dDevice,
    xq: &D3dQueue,
    presented: &D3dFence,
    copied: &D3dFence,
    desc: &windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DESC,
) {
    use windows::Win32::Graphics::Direct3D12::*;
    {
        let mut guard = lock();
        let Some(xr) = guard.as_mut() else { return };
        if let Err(why) = xr.session(device, xq) {
            return xr.fail(why);
        }
    }
    // SAFETY: plain D3D12 object creation.
    let made = unsafe {
        (|| -> windows::core::Result<(ID3D12CommandAllocator, ID3D12GraphicsCommandList)> {
            let allocator: ID3D12CommandAllocator =
                device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let list: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
            list.Close()?;
            Ok((allocator, list))
        })()
    };
    let (allocator, list) = match made {
        Ok(m) => m,
        Err(e) => {
            return lock()
                .as_mut()
                .map_or((), |xr| xr.fail(format!("no XR command list: {e}")));
        }
    };
    let controls = {
        let guard = lock();
        guard.as_ref().and_then(|xr| {
            xr.controls()
                .map_err(|why| tracing::warn!(%why, "VICTORY_VR_XR: no controllers"))
                .ok()
        })
    };
    let mut k = 0u64;
    let mut shown = false;
    loop {
        let mut guard = lock();
        let Some(xr) = guard.as_mut() else { return };
        if xr.failed {
            return;
        }
        xr.poll();
        if !xr.running {
            drop(guard);
            std::thread::sleep(std::time::Duration::from_millis(10));
            continue;
        }
        if xr.chains.is_empty()
            && let Err(why) = xr.chains(desc)
        {
            return xr.fail(why);
        }
        // Take the newest game frame only when an image will be acquired for it.
        let mut job = None;
        if let Err(why) = xr.begin(|| {
            let mut s = shared();
            job = s.job.take();
            if job.is_some() {
                k += 1;
                s.copying = k;
            }
            job.is_some()
        }) {
            return xr.fail(why);
        }
        if let (Some(c), Some(time)) = (&controls, xr.frame.as_ref().map(|f| f.time)) {
            xr.read_controls(c, time);
        }
        if let Some(job) = &job {
            let t0 = std::time::Instant::now();
            if let Err(why) = copy_eyes(xr, &allocator, &list, xq, presented, copied, job, k) {
                return xr.fail(why);
            }
            xr.rendered = job.poses;
            timing(3, t0.elapsed());
            shown = true;
        }
        let t0 = std::time::Instant::now();
        xr.end(shown);
        timing(4, t0.elapsed());
    }
}

/// Records and sends the eye -> swapchain image copies of `job` on the XR queue, then releases
/// the images. The allocator is reused: first wait until the previous copies are done.
#[allow(clippy::too_many_arguments)]
fn copy_eyes(
    xr: &mut Xr,
    allocator: &windows::Win32::Graphics::Direct3D12::ID3D12CommandAllocator,
    list: &windows::Win32::Graphics::Direct3D12::ID3D12GraphicsCommandList,
    xq: &D3dQueue,
    presented: &D3dFence,
    copied: &D3dFence,
    job: &Job,
    k: u64,
) -> Result<(), String> {
    use windows::Win32::Graphics::Direct3D12::*;
    #[repr(C)]
    struct Plain {
        ty: u32,
        next: usize,
    }
    let release: unsafe extern "system" fn(u64, *const Plain) -> XrResult = xr
        .f(c"xrReleaseSwapchainImage")
        .ok_or("no xrReleaseSwapchainImage")?;
    let transition = |r: &D3dResource, before, after| D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: std::mem::ManuallyDrop::new(Some(r.clone())),
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    };
    let drop_barriers = |bs: &mut [D3D12_RESOURCE_BARRIER]| {
        for b in bs {
            // SAFETY: each barrier is a transition made above; its resource reference is dropped once.
            unsafe {
                let t = std::mem::ManuallyDrop::take(&mut b.Anonymous.Transition);
                drop(std::mem::ManuallyDrop::into_inner(t.pResource));
            }
        }
    };
    // SAFETY: our fence, allocator and list; the images handed over by the runtime as render
    // targets; the eyes in COPY_DEST between uses (the game queue waits for `copied` before it
    // writes them again).
    unsafe {
        if copied.GetCompletedValue() + 1 < k {
            copied
                .SetEventOnCompletion(k - 1, windows::Win32::Foundation::HANDLE::default())
                .map_err(|e| format!("XR fence wait: {e}"))?;
        }
        allocator
            .Reset()
            .map_err(|e| format!("XR allocator reset: {e}"))?;
        list.Reset(allocator, None)
            .map_err(|e| format!("XR list reset: {e}"))?;
        for (eye, chain) in xr.chains.iter().enumerate() {
            let Some(image) = chain.acquired.and_then(|i| chain.images.get(i as usize)) else {
                continue;
            };
            let src_res = &job.eyes[eye];
            let sd = src_res.GetDesc();
            *SOURCE.lock().unwrap_or_else(|e| e.into_inner()) = (sd.Width as u32, sd.Height);
            let x0 = (sd.Width as u32).saturating_sub(chain.width) / 2;
            let y0 = sd.Height.saturating_sub(chain.height) / 2;
            let bx = D3D12_BOX {
                left: x0,
                top: y0,
                front: 0,
                right: x0 + chain.width.min(sd.Width as u32),
                bottom: y0 + chain.height.min(sd.Height),
                back: 1,
            };
            let mut to = [
                transition(
                    image,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                ),
                transition(
                    src_res,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                ),
            ];
            list.ResourceBarrier(&to);
            let dst = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(image.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    SubresourceIndex: 0,
                },
            };
            let src = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(src_res.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    SubresourceIndex: 0,
                },
            };
            list.CopyTextureRegion(&dst, 0, 0, 0, &src, Some(&bx));
            drop(std::mem::ManuallyDrop::into_inner(dst.pResource));
            drop(std::mem::ManuallyDrop::into_inner(src.pResource));
            let mut back = [
                transition(
                    image,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                ),
                transition(
                    src_res,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                ),
            ];
            list.ResourceBarrier(&back);
            drop_barriers(&mut to);
            drop_barriers(&mut back);
        }
        list.Close().map_err(|e| format!("XR list close: {e}"))?;
        xq.Wait(presented, job.ready)
            .map_err(|e| format!("XR queue wait: {e}"))?;
        xq.ExecuteCommandLists(&[Some(
            windows::core::Interface::cast(list).map_err(|e| format!("XR list: {e}"))?,
        )]);
        xq.Signal(copied, k)
            .map_err(|e| format!("XR queue signal: {e}"))?;
    }
    for chain in &mut xr.chains {
        if chain.acquired.take().is_some() {
            // SAFETY: the image acquired in `begin`, its copy on the session's queue.
            unsafe {
                release(
                    chain.handle,
                    &Plain {
                        ty: TYPE_SWAPCHAIN_IMAGE_RELEASE_INFO,
                        next: 0,
                    },
                )
            };
            chain.released = true;
        }
    }
    Ok(())
}

impl Xr {
    /// Ends the frame begun in `begin`: a projection layer of both eyes once images were
    /// released at least once (`shown`) and the runtime wants this frame rendered.
    fn end(&mut self, shown: bool) {
        #[repr(C)]
        struct EndInfo {
            ty: u32,
            next: usize,
            time: i64,
            blend: u32,
            count: u32,
            layers: *const *const CompositionLayerProjection,
        }
        let Some(frame) = self.frame.take() else {
            return;
        };
        let Some(end) =
            self.f::<unsafe extern "system" fn(u64, *const EndInfo) -> XrResult>(c"xrEndFrame")
        else {
            return;
        };
        let views: Vec<CompositionLayerProjectionView> = self
            .chains
            .iter()
            .enumerate()
            .filter(|(_, c)| c.released)
            .map(|(eye, chain)| CompositionLayerProjectionView {
                ty: TYPE_COMPOSITION_LAYER_PROJECTION_VIEW,
                next: 0,
                // The pose this eye's image was rendered with (`VICTORY_VR_LAYER_POSE=display`:
                // this display slot's located view, the old behaviour).
                pose: if layer_pose_display() {
                    frame.views[eye].pose
                } else {
                    self.rendered[eye].unwrap_or(frame.views[eye].pose)
                },
                // VICTORY_VR_LAYER_FOV=hmd: the runtime's FOV (image stretched to the headset's).
                fov: if layer_fov_hmd() {
                    frame.views[eye].fov
                } else {
                    image_fov(chain.width, chain.height).unwrap_or(frame.views[eye].fov)
                },
                swapchain: chain.handle,
                rect: [0, 0, chain.width as i32, chain.height as i32],
                array_index: 0,
            })
            .collect();
        let layer = CompositionLayerProjection {
            ty: TYPE_COMPOSITION_LAYER_PROJECTION,
            next: 0,
            flags: 0,
            space: self.space,
            count: views.len() as u32,
            views: views.as_ptr(),
        };
        let layers = [&layer as *const CompositionLayerProjection];
        let with = shown && frame.render && views.len() == 2;
        let info = EndInfo {
            ty: TYPE_FRAME_END_INFO,
            next: 0,
            time: frame.time,
            blend: BLEND_OPAQUE,
            count: u32::from(with),
            layers: if with {
                layers.as_ptr()
            } else {
                std::ptr::null()
            },
        };
        // SAFETY: the session's xrEndFrame with a layer whose views outlive the call.
        let r = unsafe { end(self.session, &info) };
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if r < 0 || n.is_power_of_two() {
            tracing::info!(n, r, layers = info.count, "VICTORY_VR_XR: frames ended");
        }
    }
}

/// Time per display slot on the XR thread (0 xrWaitFrame, 1 xrBeginFrame, 2 locate + acquire +
/// wait images, 3 copies + release, 4 xrEndFrame), logged as averages every 512 slots.
fn timing(slot: usize, d: std::time::Duration) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static SUM: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
    static N: AtomicU64 = AtomicU64::new(0);
    SUM[slot].fetch_add(d.as_micros() as u64, Relaxed);
    if slot == 4 && (N.fetch_add(1, Relaxed) + 1) % 512 == 0 {
        let ms: Vec<String> = SUM
            .iter()
            .map(|s| format!("{:.2}", s.swap(0, Relaxed) as f64 / 512.0 / 1000.0))
            .collect();
        tracing::info!(
            "VICTORY_VR_XR: XR thread ms per display slot in wait, begin, locate+acquire, copies+release, end: {}",
            ms.join(" ")
        );
    }
}

fn layer_pose_display() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_VR_LAYER_POSE").is_ok_and(|v| v == "display"))
}

fn layer_fov_hmd() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_VR_LAYER_FOV").is_ok_and(|v| v == "hmd"))
}

// ---- Controllers -> the title's pad ----
//
// An action set read on the XR thread each display slot; the result is merged into pad 0 by
// `victory-hle`'s gameinput (`victory_gpu::vr_pad`). Bindings are suggested for Touch, Index,
// WMR and the simple controller; the runtime picks the one the hardware has.
// Mapping (pad as the title knows it): left stick = move, right stick = look/aim, triggers =
// LT aim/brake and RT shoot/accelerate, grips = LB/RB, A/B (right), X/Y (left; Index: left A/B),
// left menu = Menu, stick clicks = L3/R3.

/// The controllers as a pad: GameInput button bits and axes (-1..1, triggers 0..1).
#[derive(Clone, Copy, Debug, Default)]
pub struct VrPad {
    pub buttons: u32,
    pub left_trigger: f32,
    pub right_trigger: f32,
    pub left_x: f32,
    pub left_y: f32,
    pub right_x: f32,
    pub right_y: f32,
    /// Session 28 (VR only, not sent to the title): grab (grip force) and finger curl per hand (0 left, 1 right),
    /// thumb resting and index finger touching the trigger.
    pub grab: [f32; 2],
    pub curl: [f32; 2],
    pub thumb: [bool; 2],
    pub index_touch: [bool; 2],
}

static PAD: std::sync::Mutex<Option<(std::time::Instant, VrPad)>> = std::sync::Mutex::new(None);

/// Session 32: whether the controllers' state was ever stored.
pub(crate) fn pad_seen() -> bool {
    PAD.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// The controllers' latest state, if read in the last 200 ms.
pub(crate) fn pad() -> Option<VrPad> {
    let p = PAD.lock().unwrap_or_else(|e| e.into_inner());
    p.filter(|(at, _)| at.elapsed() < std::time::Duration::from_millis(200))
        .map(|(_, pad)| pad)
}

const TYPE_ACTION_STATE_BOOLEAN: u32 = 23;
const TYPE_ACTION_STATE_FLOAT: u32 = 24;
const TYPE_ACTION_STATE_VECTOR2F: u32 = 25;
const TYPE_ACTION_SET_CREATE_INFO: u32 = 28;
const TYPE_ACTION_CREATE_INFO: u32 = 29;
const TYPE_INTERACTION_PROFILE_SUGGESTED_BINDING: u32 = 51;
const TYPE_ACTION_STATE_GET_INFO: u32 = 58;
const TYPE_SESSION_ACTION_SETS_ATTACH_INFO: u32 = 60;
const TYPE_ACTIONS_SYNC_INFO: u32 = 61;
const ACTION_BOOLEAN: u32 = 1;
const ACTION_FLOAT: u32 = 2;
const ACTION_VECTOR2F: u32 = 3;
const ACTION_POSE: u32 = 4;
const TYPE_ACTION_SPACE_CREATE_INFO: u32 = 38;
const TYPE_SPACE_LOCATION: u32 = 42;

/// What an action feeds on the pad.
#[derive(Clone, Copy)]
enum Feeds {
    LeftStick,
    RightStick,
    LeftTrigger,
    RightTrigger,
    Button(u32),
    /// A hand's grip pose (0 left, 1 right): the two-handed wheel.
    Pose(usize),
    /// Session 26: the left trackpad's place (D-pad direction) and press (Index force, WMR click):
    /// pressed = a D-pad button by direction, Menu in the middle.
    PadDir,
    PadPress,
    /// A hand's haptics (0 left, 1 right): the title's rumble.
    Haptic(usize),
    /// Session 28: a hand's grab (0..1; Index: grip force), its fingers' curl (0..1), the thumb resting on a
    /// control, the index finger on the trigger.
    Grab(usize),
    Curl(usize),
    Thumb(usize),
    IndexTouch(usize),
}

/// The actions: name, type, what it feeds, bindings per profile (profile, input paths).
const ACTIONS: &[(&str, u32, Feeds, &[(&str, &[&str])])] = {
    const TOUCH: &str = "/interaction_profiles/oculus/touch_controller";
    const INDEX: &str = "/interaction_profiles/valve/index_controller";
    const WMR: &str = "/interaction_profiles/microsoft/motion_controller";
    const SIMPLE: &str = "/interaction_profiles/khr/simple_controller";
    &[
        (
            "move",
            ACTION_VECTOR2F,
            Feeds::LeftStick,
            &[
                (TOUCH, &["/user/hand/left/input/thumbstick"]),
                (INDEX, &["/user/hand/left/input/thumbstick"]),
                (WMR, &["/user/hand/left/input/thumbstick"]),
            ],
        ),
        (
            "look",
            ACTION_VECTOR2F,
            Feeds::RightStick,
            &[
                (TOUCH, &["/user/hand/right/input/thumbstick"]),
                (INDEX, &["/user/hand/right/input/thumbstick"]),
                (WMR, &["/user/hand/right/input/thumbstick"]),
            ],
        ),
        (
            "aim_brake",
            ACTION_FLOAT,
            Feeds::LeftTrigger,
            &[
                (TOUCH, &["/user/hand/left/input/trigger/value"]),
                (INDEX, &["/user/hand/left/input/trigger/value"]),
                (WMR, &["/user/hand/left/input/trigger/value"]),
            ],
        ),
        (
            "shoot_drive",
            ACTION_FLOAT,
            Feeds::RightTrigger,
            &[
                (TOUCH, &["/user/hand/right/input/trigger/value"]),
                (INDEX, &["/user/hand/right/input/trigger/value"]),
                (WMR, &["/user/hand/right/input/trigger/value"]),
                (SIMPLE, &["/user/hand/right/input/select/click"]),
            ],
        ),
        // Session 28: the grips no longer press LB/RB (an Index grip reads "held" while the controller is just held:
        // the weapon wheel and cover fired by themselves). A grip is a "grab" (Index: the force sensor, a firm
        // squeeze) for the steering wheel; LB/RB went to the right stick's down/up (`play.rs` `stick_buttons`).
        (
            "grab_left",
            ACTION_FLOAT,
            Feeds::Grab(0),
            &[
                (TOUCH, &["/user/hand/left/input/squeeze/value"]),
                (INDEX, &["/user/hand/left/input/squeeze/force"]),
                (WMR, &["/user/hand/left/input/squeeze/click"]),
            ],
        ),
        (
            "grab_right",
            ACTION_FLOAT,
            Feeds::Grab(1),
            &[
                (TOUCH, &["/user/hand/right/input/squeeze/value"]),
                (INDEX, &["/user/hand/right/input/squeeze/force"]),
                (WMR, &["/user/hand/right/input/squeeze/click"]),
            ],
        ),
        // Session 28: how closed the hand is, for the drawn fingers: middle/ring/little (Index: the grip's capacitive
        // curl), index finger (trigger value), thumb resting on a button/stick/trackpad.
        (
            "curl_left",
            ACTION_FLOAT,
            Feeds::Curl(0),
            &[
                (TOUCH, &["/user/hand/left/input/squeeze/value"]),
                (INDEX, &["/user/hand/left/input/squeeze/value"]),
                (WMR, &["/user/hand/left/input/squeeze/click"]),
            ],
        ),
        (
            "curl_right",
            ACTION_FLOAT,
            Feeds::Curl(1),
            &[
                (TOUCH, &["/user/hand/right/input/squeeze/value"]),
                (INDEX, &["/user/hand/right/input/squeeze/value"]),
                (WMR, &["/user/hand/right/input/squeeze/click"]),
            ],
        ),
        (
            "thumb_left",
            ACTION_BOOLEAN,
            Feeds::Thumb(0),
            &[
                (TOUCH, &["/user/hand/left/input/thumbstick/touch", "/user/hand/left/input/x/touch", "/user/hand/left/input/y/touch"]),
                (INDEX, &["/user/hand/left/input/thumbstick/touch", "/user/hand/left/input/a/touch", "/user/hand/left/input/b/touch", "/user/hand/left/input/trackpad/touch"]),
                (WMR, &["/user/hand/left/input/trackpad/touch"]),
            ],
        ),
        (
            "thumb_right",
            ACTION_BOOLEAN,
            Feeds::Thumb(1),
            &[
                (TOUCH, &["/user/hand/right/input/thumbstick/touch", "/user/hand/right/input/a/touch", "/user/hand/right/input/b/touch"]),
                (INDEX, &["/user/hand/right/input/thumbstick/touch", "/user/hand/right/input/a/touch", "/user/hand/right/input/b/touch", "/user/hand/right/input/trackpad/touch"]),
                (WMR, &["/user/hand/right/input/trackpad/touch"]),
            ],
        ),
        (
            "point_left",
            ACTION_BOOLEAN,
            Feeds::IndexTouch(0),
            &[
                (TOUCH, &["/user/hand/left/input/trigger/touch"]),
                (INDEX, &["/user/hand/left/input/trigger/touch"]),
            ],
        ),
        (
            "point_right",
            ACTION_BOOLEAN,
            Feeds::IndexTouch(1),
            &[
                (TOUCH, &["/user/hand/right/input/trigger/touch"]),
                (INDEX, &["/user/hand/right/input/trigger/touch"]),
            ],
        ),
        (
            "a",
            ACTION_BOOLEAN,
            Feeds::Button(BUTTON_A),
            &[
                (TOUCH, &["/user/hand/right/input/a/click"]),
                (INDEX, &["/user/hand/right/input/a/click"]),
                (WMR, &["/user/hand/right/input/trackpad/click"]),
            ],
        ),
        (
            "b",
            ACTION_BOOLEAN,
            Feeds::Button(BUTTON_B),
            &[
                (TOUCH, &["/user/hand/right/input/b/click"]),
                (INDEX, &["/user/hand/right/input/b/click"]),
                (WMR, &["/user/hand/right/input/menu/click"]),
            ],
        ),
        (
            "x",
            ACTION_BOOLEAN,
            Feeds::Button(BUTTON_X),
            &[
                (TOUCH, &["/user/hand/left/input/x/click"]),
                (INDEX, &["/user/hand/left/input/a/click"]),
                (WMR, &["/user/hand/left/input/trackpad/click"]),
            ],
        ),
        (
            "y",
            ACTION_BOOLEAN,
            Feeds::Button(BUTTON_Y),
            &[
                (TOUCH, &["/user/hand/left/input/y/click"]),
                (INDEX, &["/user/hand/left/input/b/click"]),
            ],
        ),
        (
            "menu",
            ACTION_BOOLEAN,
            Feeds::Button(MENU),
            &[
                (TOUCH, &["/user/hand/left/input/menu/click"]),
                (WMR, &["/user/hand/left/input/menu/click"]),
                (SIMPLE, &["/user/hand/left/input/menu/click"]),
            ],
        ),
        (
            "l3",
            ACTION_BOOLEAN,
            Feeds::Button(LEFT_STICK),
            &[
                (TOUCH, &["/user/hand/left/input/thumbstick/click"]),
                (INDEX, &["/user/hand/left/input/thumbstick/click"]),
                (WMR, &["/user/hand/left/input/thumbstick/click"]),
            ],
        ),
        (
            "grip_pose_left",
            ACTION_POSE,
            Feeds::Pose(0),
            &[
                (TOUCH, &["/user/hand/left/input/grip/pose"]),
                (INDEX, &["/user/hand/left/input/grip/pose"]),
                (WMR, &["/user/hand/left/input/grip/pose"]),
                (SIMPLE, &["/user/hand/left/input/grip/pose"]),
            ],
        ),
        (
            "grip_pose_right",
            ACTION_POSE,
            Feeds::Pose(1),
            &[
                (TOUCH, &["/user/hand/right/input/grip/pose"]),
                (INDEX, &["/user/hand/right/input/grip/pose"]),
                (WMR, &["/user/hand/right/input/grip/pose"]),
                (SIMPLE, &["/user/hand/right/input/grip/pose"]),
            ],
        ),
        (
            "aim_pose_right",
            ACTION_POSE,
            Feeds::Pose(2),
            &[
                (TOUCH, &["/user/hand/right/input/aim/pose"]),
                (INDEX, &["/user/hand/right/input/aim/pose"]),
                (WMR, &["/user/hand/right/input/aim/pose"]),
                (SIMPLE, &["/user/hand/right/input/aim/pose"]),
            ],
        ),
        (
            "view",
            ACTION_BOOLEAN,
            Feeds::Button(VIEW),
            &[(INDEX, &["/user/hand/right/input/trackpad/force"])],
        ),
        (
            "dpad_dir",
            ACTION_VECTOR2F,
            Feeds::PadDir,
            &[(INDEX, &["/user/hand/left/input/trackpad"]), (WMR, &["/user/hand/left/input/trackpad"])],
        ),
        (
            "dpad_press",
            ACTION_FLOAT,
            Feeds::PadPress,
            &[(INDEX, &["/user/hand/left/input/trackpad/force"])],
        ),
        (
            "haptic_left",
            ACTION_VIBRATION_OUTPUT,
            Feeds::Haptic(0),
            &[
                (TOUCH, &["/user/hand/left/output/haptic"]),
                (INDEX, &["/user/hand/left/output/haptic"]),
                (WMR, &["/user/hand/left/output/haptic"]),
                (SIMPLE, &["/user/hand/left/output/haptic"]),
            ],
        ),
        (
            "haptic_right",
            ACTION_VIBRATION_OUTPUT,
            Feeds::Haptic(1),
            &[
                (TOUCH, &["/user/hand/right/output/haptic"]),
                (INDEX, &["/user/hand/right/output/haptic"]),
                (WMR, &["/user/hand/right/output/haptic"]),
                (SIMPLE, &["/user/hand/right/output/haptic"]),
            ],
        ),
        (
            "r3",
            ACTION_BOOLEAN,
            Feeds::Button(RIGHT_STICK),
            &[
                (TOUCH, &["/user/hand/right/input/thumbstick/click"]),
                (INDEX, &["/user/hand/right/input/thumbstick/click"]),
                (WMR, &["/user/hand/right/input/thumbstick/click"]),
            ],
        ),
    ]
};
// GameInput gamepad button bits (as victory-hle's gameinput uses them).
pub(crate) const MENU: u32 = 0x1;
const VIEW: u32 = 0x2;
const DPAD_UP: u32 = 0x40;
const DPAD_DOWN: u32 = 0x80;
const DPAD_LEFT: u32 = 0x100;
const DPAD_RIGHT: u32 = 0x200;
const ACTION_VIBRATION_OUTPUT: u32 = 100;
const TYPE_HAPTIC_VIBRATION: u32 = 13;
const TYPE_HAPTIC_ACTION_INFO: u32 = 59;
pub(crate) const BUTTON_A: u32 = 0x4;
pub(crate) const BUTTON_B: u32 = 0x8;
pub(crate) const BUTTON_X: u32 = 0x10;
pub(crate) const BUTTON_Y: u32 = 0x20;
pub(crate) const LEFT_SHOULDER: u32 = 0x400;
pub(crate) const RIGHT_SHOULDER: u32 = 0x800;
const LEFT_STICK: u32 = 0x1000;
const RIGHT_STICK: u32 = 0x2000;

/// The action set and its actions, made once the session exists.
struct Controls {
    set: u64,
    actions: Vec<(u64, u32, Feeds)>,
    /// The hands' grip spaces and the right hand's aim space (0 when not made).
    hands: [u64; 3],
}

impl Xr {
    fn path(&self, s: &str) -> Option<u64> {
        let f: unsafe extern "system" fn(Instance, *const c_char, *mut u64) -> XrResult =
            self.f(c"xrStringToPath")?;
        let c = std::ffi::CString::new(s).ok()?;
        let mut p = 0;
        // SAFETY: a NUL-terminated path string.
        (unsafe { f(self.instance, c.as_ptr(), &mut p) } >= 0).then_some(p)
    }

    /// Action set, actions, suggested bindings, attached to the session.
    fn controls(&self) -> Result<Controls, String> {
        #[repr(C)]
        struct SetInfo {
            ty: u32,
            next: usize,
            name: [c_char; 64],
            localized: [c_char; 128],
            priority: u32,
        }
        #[repr(C)]
        struct ActionInfo {
            ty: u32,
            next: usize,
            name: [c_char; 64],
            kind: u32,
            count_sub: u32,
            subs: *const u64,
            localized: [c_char; 128],
        }
        #[repr(C)]
        struct Suggested {
            action: u64,
            binding: u64,
        }
        #[repr(C)]
        struct ProfileBindings {
            ty: u32,
            next: usize,
            profile: u64,
            count: u32,
            bindings: *const Suggested,
        }
        #[repr(C)]
        struct Attach {
            ty: u32,
            next: usize,
            count: u32,
            sets: *const u64,
        }
        let create_set: unsafe extern "system" fn(Instance, *const SetInfo, *mut u64) -> XrResult =
            self.f(c"xrCreateActionSet").ok_or("no xrCreateActionSet")?;
        let create_action: unsafe extern "system" fn(u64, *const ActionInfo, *mut u64) -> XrResult =
            self.f(c"xrCreateAction").ok_or("no xrCreateAction")?;
        let suggest: unsafe extern "system" fn(Instance, *const ProfileBindings) -> XrResult = self
            .f(c"xrSuggestInteractionProfileBindings")
            .ok_or("no xrSuggestInteractionProfileBindings")?;
        let attach: unsafe extern "system" fn(u64, *const Attach) -> XrResult = self
            .f(c"xrAttachSessionActionSets")
            .ok_or("no xrAttachSessionActionSets")?;
        let mut set = 0;
        let si = SetInfo {
            ty: TYPE_ACTION_SET_CREATE_INFO,
            next: 0,
            name: name("victory"),
            localized: name("VIctory"),
            priority: 0,
        };
        // SAFETY: OpenXR calls with structures that outlive them.
        let r = unsafe { create_set(self.instance, &si, &mut set) };
        if r < 0 {
            return Err(format!("xrCreateActionSet: XrResult {r}"));
        }
        let mut actions = Vec::new();
        let mut by_profile: std::collections::BTreeMap<&str, Vec<Suggested>> =
            std::collections::BTreeMap::new();
        for &(n, kind, feeds, bindings) in ACTIONS {
            let ai = ActionInfo {
                ty: TYPE_ACTION_CREATE_INFO,
                next: 0,
                name: name(n),
                kind,
                count_sub: 0,
                subs: std::ptr::null(),
                localized: name(n),
            };
            let mut action = 0;
            let r = unsafe { create_action(set, &ai, &mut action) };
            if r < 0 {
                return Err(format!("xrCreateAction {n}: XrResult {r}"));
            }
            actions.push((action, kind, feeds));
            for &(profile, paths) in bindings {
                for p in paths {
                    if let Some(binding) = self.path(p) {
                        by_profile
                            .entry(profile)
                            .or_default()
                            .push(Suggested { action, binding });
                    }
                }
            }
        }
        let mut accepted = Vec::new();
        for (profile, list) in &by_profile {
            let Some(pp) = self.path(profile) else {
                continue;
            };
            let pb = ProfileBindings {
                ty: TYPE_INTERACTION_PROFILE_SUGGESTED_BINDING,
                next: 0,
                profile: pp,
                count: list.len() as u32,
                bindings: list.as_ptr(),
            };
            let r = unsafe { suggest(self.instance, &pb) };
            if r >= 0 {
                accepted.push(profile.rsplit('/').next().unwrap_or(profile));
            } else {
                tracing::warn!(profile, r, "VICTORY_VR_XR: controller bindings refused");
            }
        }
        let sets = [set];
        let r = unsafe {
            attach(
                self.session,
                &Attach {
                    ty: TYPE_SESSION_ACTION_SETS_ATTACH_INFO,
                    next: 0,
                    count: 1,
                    sets: sets.as_ptr(),
                },
            )
        };
        if r < 0 {
            return Err(format!("xrAttachSessionActionSets: XrResult {r}"));
        }
        #[repr(C)]
        struct SpaceInfo {
            ty: u32,
            next: usize,
            action: u64,
            sub: u64,
            pose: Posef,
        }
        let mut hands = [0u64; 3];
        if let Some(create_space) =
            self.f::<unsafe extern "system" fn(u64, *const SpaceInfo, *mut u64) -> XrResult>(
                c"xrCreateActionSpace",
            )
        {
            for &(action, _, feeds) in &actions {
                if let Feeds::Pose(hand) = feeds {
                    let info = SpaceInfo {
                        ty: TYPE_ACTION_SPACE_CREATE_INFO,
                        next: 0,
                        action,
                        sub: 0,
                        pose: Posef {
                            orientation: [0.0, 0.0, 0.0, 1.0],
                            position: [0.0; 3],
                        },
                    };
                    // SAFETY: as above.
                    if unsafe { create_space(self.session, &info, &mut hands[hand]) } < 0 {
                        hands[hand] = 0;
                    }
                }
            }
        }
        tracing::info!(actions = actions.len(), profiles = ?accepted, hands = hands.iter().filter(|&&h| h != 0).count(), "VICTORY_VR_XR: controller actions attached");
        Ok(Controls {
            set,
            actions,
            hands,
        })
    }

    /// Two-handed wheel: the angle of the line from the left to the right grip against the
    /// horizontal (right hand lower = turn right), as a stick x: +-60 degrees = full lock.
    fn wheel(&self, c: &Controls, time: i64) -> Option<f32> {
        #[repr(C)]
        struct Location {
            ty: u32,
            next: usize,
            flags: u64,
            pose: Posef,
        }
        let locate: unsafe extern "system" fn(u64, u64, i64, *mut Location) -> XrResult =
            self.f(c"xrLocateSpace")?;
        let mut at = [[0f32; 3]; 2];
        for (hand, &space) in c.hands[..2].iter().enumerate() {
            if space == 0 {
                return None;
            }
            let mut l = Location {
                ty: TYPE_SPACE_LOCATION,
                next: 0,
                flags: 0,
                pose: Posef::default(),
            };
            // SAFETY: our action space located in the session's reference space.
            if unsafe { locate(space, self.space, time, &mut l) } < 0 || l.flags & 0x2 == 0 {
                return None;
            }
            at[hand] = l.pose.position;
        }
        let (dx, dy, dz) = (
            at[1][0] - at[0][0],
            at[1][1] - at[0][1],
            at[1][2] - at[0][2],
        );
        let across = (dx * dx + dz * dz).sqrt();
        if across < 0.1 {
            return None;
        }
        let angle = dy.atan2(across);
        Some((-angle / 60f32.to_radians()).clamp(-1.0, 1.0))
    }

    /// The LOCAL origin's height above the floor (STAGE space), if the runtime has a stage space and tracks it.
    fn floor_height(&self, time: i64) -> Option<f32> {
        if self.stage == 0 {
            return None;
        }
        #[repr(C)]
        struct Location {
            ty: u32,
            next: usize,
            flags: u64,
            pose: Posef,
        }
        let locate: unsafe extern "system" fn(u64, u64, i64, *mut Location) -> XrResult = self.f(c"xrLocateSpace")?;
        let mut l = Location {
            ty: TYPE_SPACE_LOCATION,
            next: 0,
            flags: 0,
            pose: Posef::default(),
        };
        // SAFETY: our LOCAL space located in the STAGE space (both made by this session).
        (unsafe { locate(self.space, self.stage, time, &mut l) } >= 0 && l.flags & 0x2 != 0).then_some(l.pose.position[1])
    }

    /// The right controller's aim pose (LOCAL space), if tracked.
    fn locate_aim(&self, c: &Controls, time: i64) -> Option<Posef> {
        #[repr(C)]
        struct Location {
            ty: u32,
            next: usize,
            flags: u64,
            pose: Posef,
        }
        if c.hands[2] == 0 {
            return None;
        }
        let locate: unsafe extern "system" fn(u64, u64, i64, *mut Location) -> XrResult = self.f(c"xrLocateSpace")?;
        let mut l = Location { ty: TYPE_SPACE_LOCATION, next: 0, flags: 0, pose: Posef::default() };
        // SAFETY: our action space located in the session's reference space.
        (unsafe { locate(c.hands[2], self.space, time, &mut l) } >= 0 && l.flags & 0x3 == 0x3).then_some(l.pose)
    }

    /// Pointing aim: the right controller's aim direction against the head's, as a stick
    /// (yaw -> x, pitch -> y; 2 deg deadzone, 25 deg = full). Head = the mean of the eyes.
    fn point_aim(&self, c: &Controls, time: i64) -> Option<(f32, f32)> {
        #[repr(C)]
        struct Location {
            ty: u32,
            next: usize,
            flags: u64,
            pose: Posef,
        }
        if c.hands[2] == 0 {
            return None;
        }
        let locate: unsafe extern "system" fn(u64, u64, i64, *mut Location) -> XrResult =
            self.f(c"xrLocateSpace")?;
        let mut l = Location {
            ty: TYPE_SPACE_LOCATION,
            next: 0,
            flags: 0,
            pose: Posef::default(),
        };
        // SAFETY: our action space located in the session's reference space.
        if unsafe { locate(c.hands[2], self.space, time, &mut l) } < 0 || l.flags & 0x1 == 0 {
            return None;
        }
        let head = (*POSES.lock().unwrap_or_else(|e| e.into_inner()))?[0];
        // -Z forward, rotated by a unit quaternion (x, y, z, w).
        let forward = |q: [f32; 4]| {
            let [x, y, z, w] = q;
            [
                -2.0 * (x * z + w * y),
                -2.0 * (y * z - w * x),
                -(1.0 - 2.0 * (x * x + y * y)),
            ]
        };
        let angles = |v: [f32; 3]| (v[0].atan2(-v[2]), v[1].clamp(-1.0, 1.0).asin());
        let (hy, hp) = angles(forward(head.orientation));
        let (cy, cp) = angles(forward(l.pose.orientation));
        let wrap = |a: f32| {
            (a + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI
        };
        // Radians: yaw to the right, pitch up, of the controller's ray against the head's.
        Some((wrap(cy - hy), cp - hp))
    }

    /// The hands' grip poses now (LOCAL space) and how closed each hand is (grip, trigger), for the
    /// virtual hands drawn in the eyes ([`hand_capsules`]).
    fn locate_hands(&self, c: &Controls, time: i64, pad: &VrPad) {
        #[repr(C)]
        struct Location {
            ty: u32,
            next: usize,
            flags: u64,
            pose: Posef,
        }
        let Some(locate) = self.f::<unsafe extern "system" fn(u64, u64, i64, *mut Location) -> XrResult>(c"xrLocateSpace") else {
            return;
        };
        let mut hands = [None; 2];
        for (hand, slot) in hands.iter_mut().enumerate() {
            let space = c.hands[hand];
            if space == 0 {
                continue;
            }
            let mut l = Location { ty: TYPE_SPACE_LOCATION, next: 0, flags: 0, pose: Posef::default() };
            // SAFETY: our action space located in the session's reference space.
            if unsafe { locate(space, self.space, time, &mut l) } >= 0 && l.flags & 0x3 == 0x3 {
                let _ = pad;
                *slot = Some((l.pose, 0.0));
            }
        }
        *HANDS.lock().unwrap_or_else(|e| e.into_inner()) = (Some(std::time::Instant::now()), hands);
    }

    /// The title's rumble on the controllers: the low-frequency motor on the left hand, the high one
    /// on the right, each display slot while it runs (a 50 ms pulse, renewed), stopped when it stops.
    fn haptics(&self, c: &Controls) {
        #[repr(C)]
        struct Info {
            ty: u32,
            next: usize,
            action: u64,
            sub: u64,
        }
        #[repr(C)]
        struct Vibration {
            ty: u32,
            next: usize,
            duration: i64,
            frequency: f32,
            amplitude: f32,
        }
        static WAS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let Some(apply) = self.f::<unsafe extern "system" fn(u64, *const Info, *const Vibration) -> XrResult>(c"xrApplyHapticFeedback")
        else {
            return;
        };
        // Session 31: our own short pulses (grabbing the steering wheel), on top of the title's rumble.
        let pulses = std::mem::take(&mut *PULSES.lock().unwrap_or_else(|e| e.into_inner()));
        if pulses.iter().any(Option::is_some) {
            for &(action, _, feeds) in &c.actions {
                let Feeds::Haptic(hand) = feeds else { continue };
                let Some((amplitude, ms)) = pulses[hand.min(1)] else { continue };
                let v = Vibration {
                    ty: TYPE_HAPTIC_VIBRATION,
                    next: 0,
                    duration: i64::from(ms) * 1_000_000,
                    frequency: 0.0,
                    amplitude: (amplitude * haptic_gain()).clamp(0.0, 1.0),
                };
                // SAFETY: OpenXR call with structures that outlive it.
                unsafe { apply(self.session, &Info { ty: TYPE_HAPTIC_ACTION_INFO, next: 0, action, sub: 0 }, &v) };
            }
        }
        let (low, high, at) = *RUMBLE.lock().unwrap_or_else(|e| e.into_inner());
        let live = at.is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(500)) && (low | high) != 0;
        if !live && !WAS.swap(false, std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        WAS.store(live, std::sync::atomic::Ordering::Relaxed);
        let gain = haptic_gain();
        for &(action, _, feeds) in &c.actions {
            let Feeds::Haptic(hand) = feeds else { continue };
            let speed = if hand == 0 { low } else { high };
            let amplitude = if live { (f32::from(speed) / 65535.0 * gain).clamp(0.0, 1.0) } else { 0.0 };
            let v = Vibration { ty: TYPE_HAPTIC_VIBRATION, next: 0, duration: 50_000_000, frequency: 0.0, amplitude };
            // SAFETY: OpenXR call with structures that outlive it.
            unsafe { apply(self.session, &Info { ty: TYPE_HAPTIC_ACTION_INFO, next: 0, action, sub: 0 }, &v) };
        }
    }

    /// Swing to punch (`VICTORY_VR_PUNCH`, default on; `0` off, or the pad button to press: `b`
    /// (default), `a`, `rt`): a hand moving faster than `VICTORY_VR_PUNCH_SPEED` (m/s, default 2.2)
    /// mostly away from the head presses the title's melee button for 120 ms (0.35 s apart).
    /// Not while aiming (LT) or holding the wheel. Returns the button bits to add now.
    fn punch(&self, c: &Controls, time: i64) -> Option<u32> {
        #[repr(C)]
        struct Location {
            ty: u32,
            next: usize,
            flags: u64,
            pose: Posef,
        }
        struct Swing {
            last: [Option<(i64, [f32; 3])>; 2],
            until: Option<std::time::Instant>,
            next_ok: Option<std::time::Instant>,
        }
        static S: std::sync::Mutex<Swing> = std::sync::Mutex::new(Swing { last: [None; 2], until: None, next_ok: None });
        let bit = punch_button()?;
        let locate: unsafe extern "system" fn(u64, u64, i64, *mut Location) -> XrResult = self.f(c"xrLocateSpace")?;
        let head = (*POSES.lock().unwrap_or_else(|e| e.into_inner()))?;
        let head_at: [f32; 3] = std::array::from_fn(|i| 0.5 * (head[0].position[i] + head[1].position[i]));
        let mut s = S.lock().unwrap_or_else(|e| e.into_inner());
        let now = std::time::Instant::now();
        let mut hit = false;
        for hand in 0..2 {
            let space = c.hands[hand];
            if space == 0 {
                continue;
            }
            let mut l = Location { ty: TYPE_SPACE_LOCATION, next: 0, flags: 0, pose: Posef::default() };
            // SAFETY: our action space located in the session's reference space.
            if unsafe { locate(space, self.space, time, &mut l) } < 0 || l.flags & 0x2 == 0 {
                s.last[hand] = None;
                continue;
            }
            let p = l.pose.position;
            if let Some((t0, p0)) = s.last[hand] {
                let dt = (time - t0) as f32 * 1e-9;
                if dt > 1e-3 && dt < 0.1 {
                    let v: [f32; 3] = std::array::from_fn(|i| (p[i] - p0[i]) / dt);
                    let speed = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
                    // Away from the head: the velocity along head -> hand.
                    let d: [f32; 3] = std::array::from_fn(|i| p[i] - head_at[i]);
                    let dl = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1e-3);
                    let away = (v[0] * d[0] + v[1] * d[1] + v[2] * d[2]) / dl;
                    if speed > punch_speed() && away > 0.6 * speed {
                        hit = true;
                    }
                }
            }
            s.last[hand] = Some((time, p));
        }
        if hit && s.next_ok.is_none_or(|t| now >= t) {
            s.until = Some(now + std::time::Duration::from_millis(120));
            s.next_ok = Some(now + std::time::Duration::from_millis(350));
            tracing::debug!("VR: swing -> melee");
        }
        s.until.filter(|&t| now < t).map(|_| bit)
    }

    /// Syncs the actions (the session must be focused) and stores them as a pad; `time` = the
    /// frame's predicted display time (hand poses).
    fn read_controls(&self, c: &Controls, time: i64) {
        #[repr(C)]
        struct Active {
            set: u64,
            sub: u64,
        }
        #[repr(C)]
        struct SyncInfo {
            ty: u32,
            next: usize,
            count: u32,
            active: *const Active,
        }
        #[repr(C)]
        struct GetInfo {
            ty: u32,
            next: usize,
            action: u64,
            sub: u64,
        }
        #[repr(C)]
        struct StateBool {
            ty: u32,
            next: usize,
            current: u32,
            changed: u32,
            last: i64,
            active: u32,
        }
        #[repr(C)]
        struct StateFloat {
            ty: u32,
            next: usize,
            current: f32,
            changed: u32,
            last: i64,
            active: u32,
        }
        #[repr(C)]
        struct StateVec {
            ty: u32,
            next: usize,
            x: f32,
            y: f32,
            changed: u32,
            last: i64,
            active: u32,
        }
        let (Some(sync), Some(get_b), Some(get_f), Some(get_v)) = (
            self.f::<unsafe extern "system" fn(u64, *const SyncInfo) -> XrResult>(c"xrSyncActions"),
            self.f::<unsafe extern "system" fn(u64, *const GetInfo, *mut StateBool) -> XrResult>(
                c"xrGetActionStateBoolean",
            ),
            self.f::<unsafe extern "system" fn(u64, *const GetInfo, *mut StateFloat) -> XrResult>(
                c"xrGetActionStateFloat",
            ),
            self.f::<unsafe extern "system" fn(u64, *const GetInfo, *mut StateVec) -> XrResult>(
                c"xrGetActionStateVector2f",
            ),
        ) else {
            return;
        };
        let active = [Active { set: c.set, sub: 0 }];
        // SAFETY: OpenXR calls with structures that outlive them.
        let r = unsafe {
            sync(
                self.session,
                &SyncInfo {
                    ty: TYPE_ACTIONS_SYNC_INFO,
                    next: 0,
                    count: 1,
                    active: active.as_ptr(),
                },
            )
        };
        // XR_SESSION_NOT_FOCUSED (8) is a success code: inputs read as inactive then.
        if r < 0 {
            return;
        }
        let mut pad = VrPad::default();
        let mut any = false;
        // Session 28 checks: the input script's pad as one more controller (`VICTORY_VR_SCRIPT=1`, larp-hle's
        // vr_input hands it over), so scripted runs go through the VR mapping (stick buttons, aim).
        if let Some(s) = script_pad() {
            pad = s;
            any = true;
        }
        let (mut pad_dir, mut pad_press) = ((0f32, 0f32), 0f32);
        for &(action, kind, feeds) in &c.actions {
            let gi = GetInfo {
                ty: TYPE_ACTION_STATE_GET_INFO,
                next: 0,
                action,
                sub: 0,
            };
            match kind {
                ACTION_VECTOR2F => {
                    let mut s = StateVec {
                        ty: TYPE_ACTION_STATE_VECTOR2F,
                        next: 0,
                        x: 0.0,
                        y: 0.0,
                        changed: 0,
                        last: 0,
                        active: 0,
                    };
                    if unsafe { get_v(self.session, &gi, &mut s) } >= 0 && s.active != 0 {
                        any = true;
                        let far = |a: f32, b: f32| if b.abs() > a.abs() { b } else { a };
                        match feeds {
                            Feeds::LeftStick => (pad.left_x, pad.left_y) = (far(pad.left_x, s.x), far(pad.left_y, s.y)),
                            Feeds::RightStick => (pad.right_x, pad.right_y) = (far(pad.right_x, s.x), far(pad.right_y, s.y)),
                            Feeds::PadDir => pad_dir = (s.x, s.y),
                            _ => {}
                        }
                    }
                }
                ACTION_FLOAT => {
                    let mut s = StateFloat {
                        ty: TYPE_ACTION_STATE_FLOAT,
                        next: 0,
                        current: 0.0,
                        changed: 0,
                        last: 0,
                        active: 0,
                    };
                    if unsafe { get_f(self.session, &gi, &mut s) } >= 0 && s.active != 0 {
                        any = true;
                        match feeds {
                            Feeds::LeftTrigger => pad.left_trigger = pad.left_trigger.max(s.current),
                            Feeds::RightTrigger => pad.right_trigger = pad.right_trigger.max(s.current),
                            Feeds::PadPress => pad_press = pad_press.max(s.current),
                            Feeds::Grab(h) => pad.grab[h] = s.current,
                            Feeds::Curl(h) => pad.curl[h] = s.current,
                            _ => {}
                        }
                    }
                }
                ACTION_POSE | ACTION_VIBRATION_OUTPUT => {}
                _ => {
                    let mut s = StateBool {
                        ty: TYPE_ACTION_STATE_BOOLEAN,
                        next: 0,
                        current: 0,
                        changed: 0,
                        last: 0,
                        active: 0,
                    };
                    if unsafe { get_b(self.session, &gi, &mut s) } >= 0 && s.active != 0 {
                        any = true;
                        if let Feeds::Button(bit) = feeds
                            && s.current != 0
                        {
                            pad.buttons |= bit;
                        }
                        if let Feeds::PadPress = feeds
                            && s.current != 0
                        {
                            pad_press = 1.0;
                        }
                        match feeds {
                            Feeds::Thumb(h) => pad.thumb[h] = s.current != 0,
                            Feeds::IndexTouch(h) => pad.index_touch[h] = s.current != 0,
                            _ => {}
                        }
                    }
                }
            }
        }
        if pad_press > 0.5 {
            // The left trackpad pressed: a D-pad direction, Menu in the middle.
            let (x, y) = pad_dir;
            pad.buttons |= if x.hypot(y) < 0.4 {
                MENU
            } else if y.abs() >= x.abs() {
                if y > 0.0 { DPAD_UP } else { DPAD_DOWN }
            } else if x > 0.0 {
                DPAD_RIGHT
            } else {
                DPAD_LEFT
            };
        }
        self.locate_hands(c, time, &pad);
        self.locate_joints(time);
        // Session 27: pointer aim, laser, reload gesture, wrist panel (`play.rs`).
        // Session 33 `ui`: the poses the menu's laser reads (after the title's pad is built, below).
        let ui_poses: (Option<Posef>, [Option<Posef>; 2], Option<Posef>);
        {
            let grips = {
                let (at, h) = *HANDS.lock().unwrap_or_else(|e| e.into_inner());
                if at.is_some() { h.map(|x| x.map(|(p, _)| p)) } else { [None; 2] }
            };
            let head = (*POSES.lock().unwrap_or_else(|e| e.into_inner())).map(|e| Posef {
                orientation: e[0].orientation,
                position: std::array::from_fn(|i| 0.5 * (e[0].position[i] + e[1].position[i])),
            });
            let mut right_aim = self.locate_aim(c, time);
            // Session 30: test grips (checks): the aim follows the right test grip (its -z turned 60 deg down, as a
            // natural hold's pointing ray).
            let mut grips = grips;
            super::play::grip_test(head, &mut grips);
            if std::env::var_os("VICTORY_VR_GRIP_TEST").is_some()
                && let Some(g) = grips[1]
            {
                let down = [(-30f32).to_radians().sin(), 0.0, 0.0, (-30f32).to_radians().cos()];
                let q = [
                    g.orientation[3] * down[0] + g.orientation[0] * down[3] + g.orientation[1] * down[2] - g.orientation[2] * down[1],
                    g.orientation[3] * down[1] - g.orientation[0] * down[2] + g.orientation[1] * down[3] + g.orientation[2] * down[0],
                    g.orientation[3] * down[2] + g.orientation[0] * down[1] - g.orientation[1] * down[0] + g.orientation[2] * down[3],
                    g.orientation[3] * down[3] - g.orientation[0] * down[0] - g.orientation[1] * down[1] - g.orientation[2] * down[2],
                ];
                right_aim = Some(Posef { orientation: q, position: g.position });
            }
            super::play::update(&mut pad, head, grips, right_aim);
            ui_poses = (head, grips, right_aim);
        }
        // Session 26: haptics from the title's rumble; swing-to-punch; comfort (snap turn, walk
        // where you look, recentre on both stick clicks held).
        self.haptics(c);
        if let Some(bit) = self.punch(c, time)
            && pad.left_trigger < 0.5
            && super::play::armed() != Some(true)
            && !super::play::steering()
            && !super::play::wheel_open()
        {
            if bit == u32::MAX {
                pad.right_trigger = 1.0;
            } else {
                pad.buttons |= bit;
            }
        }
        {
            let mut l = [pad.left_x, pad.left_y];
            let mut r = [pad.right_x, pad.right_y];
            super::comfort::pad(&mut l, &mut r, pad.buttons & (LEFT_STICK | RIGHT_STICK) == LEFT_STICK | RIGHT_STICK);
            [pad.left_x, pad.left_y] = l;
            [pad.right_x, pad.right_y] = r;
            // Session 28: the aim loop steers the title's camera onto the controller's ray (`play::aim_loop`).
            if let Some((x, y)) = super::play::aim_stick() {
                (pad.right_x, pad.right_y) = (x, y);
            }
            // Session 31: while the aim loop holds the view, the title's camera points at the laser, and the title
            // moves you relative to its camera: turn the left stick so it walks where you see (the held view).
            if let Some(d) = super::play::move_correction() {
                let (s, c) = d.sin_cos();
                let (x, y) = (pad.left_x, pad.left_y);
                (pad.left_x, pad.left_y) = (x * c + y * s, -x * s + y * c);
            }
        }
        let ray = (point_aim_mode() != 0 && pad.left_trigger > 0.5)
            .then(|| self.point_aim(c, time))
            .flatten();
        *RAY.lock().unwrap_or_else(|e| e.into_inner()) = ray
            .filter(|_| point_aim_mode() == 2)
            .map(|r| (std::time::Instant::now(), r));
        if point_aim_mode() == 1
            && let Some((x, y)) = ray
        {
            // Aiming (LT): where the right controller points against where the head looks
            // drives the right stick (2 deg deadzone, 25 deg = full), unless the stick is pushed further.
            let stick = |d: f32| {
                let d = d.to_degrees();
                if d.abs() < 2.0 {
                    0.0
                } else {
                    ((d.abs() - 2.0) / 23.0).min(1.0).copysign(d)
                }
            };
            let (x, y) = (stick(x), stick(y));
            if x.abs() > pad.right_x.abs() {
                pad.right_x = x;
            }
            if y.abs() > pad.right_y.abs() {
                pad.right_y = y;
            }
        }
        static LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if any && !LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            tracing::info!(?pad, point = ?self.point_aim(c, time), "VICTORY_VR_XR: controllers active (first read)");
        }
        // Session 33 `ui`: the VR menu (opened by F1 or a hold of the left Menu button) takes the pad while it is open:
        // the title gets a neutral pad then (no shots while clicking), and the laser clicks.
        super::ui::frame(&mut pad, ui_poses.0, ui_poses.1, ui_poses.2);
        super::blink::set_sticks(pad.left_x, pad.left_y, pad.right_x, pad.buttons);
        if any || super::comfort::testing() {
            *PAD.lock().unwrap_or_else(|e| e.into_inner()) = Some((std::time::Instant::now(), pad));
        }
    }
}

/// The hands' latest grip poses and closure (0 open .. 1 fist), with when they were located.
static HANDS: std::sync::Mutex<(Option<std::time::Instant>, [Option<(Posef, f32)>; 2])> =
    std::sync::Mutex::new((None, [None; 2]));

/// `VICTORY_VR_HANDS` (default on): virtual hands (gloves) drawn in the eyes at the controllers.
pub(crate) fn hands_on() -> bool {
    // s33 `ui`: live (settings.rs; the menu's Body page).
    super::settings::flag(super::settings::HANDS)
}

/// The virtual hands as capsules in the space of a view at `view` (LOCAL space; x right, y up, -z
/// forward), for the eye shader: per capsule two float4s, (end a, radius) and (end b, skin 0..1);
/// radius 0 = none. Two capsules a hand: the palm along the grip's -z, the fingers beyond it
/// (shorter and thicker as the hand closes).
pub(crate) fn hand_capsules(view: Posef) -> [[f32; 8]; 4] {
    let mut out = [[0f32; 8]; 4];
    if !hands_on() {
        return out;
    }
    let (at, hands) = *HANDS.lock().unwrap_or_else(|e| e.into_inner());
    if at.is_none_or(|t| t.elapsed() > std::time::Duration::from_millis(250)) {
        return out;
    }
    let inv = [-view.orientation[0], -view.orientation[1], -view.orientation[2], view.orientation[3]];
    let to_view = |p: [f32; 3]| rotate(inv, std::array::from_fn(|i| p[i] - view.position[i]));
    for (hand, h) in hands.iter().enumerate() {
        let Some((pose, closed)) = h else { continue };
        let along = |z: f32, y: f32| {
            let local = rotate(pose.orientation, [0.0, y, z]);
            to_view(std::array::from_fn(|i| pose.position[i] + local[i]))
        };
        let wrist = along(0.07, -0.01);
        let knuckles = along(-0.03, 0.0);
        let reach = 0.085 * (1.0 - 0.75 * closed);
        let tips = along(-0.03 - reach, -0.01 - 0.03 * closed);
        out[2 * hand] = [wrist[0], wrist[1], wrist[2], 0.038, knuckles[0], knuckles[1], knuckles[2], 0.0];
        out[2 * hand + 1] = [knuckles[0], knuckles[1], knuckles[2], 0.027 + 0.008 * closed, tips[0], tips[1], tips[2], 1.0];
    }
    out
}

/// The title's last pad rumble: (low motor, high motor, when).
static RUMBLE: std::sync::Mutex<(u16, u16, Option<std::time::Instant>)> = std::sync::Mutex::new((0, 0, None));
/// Session 31: pending short pulses per hand (amplitude 0..1, ms), taken at the next display slot.
static PULSES: std::sync::Mutex<[Option<(f32, u32)>; 2]> = std::sync::Mutex::new([None; 2]);

/// A short haptic pulse on a hand (0 left, 1 right), e.g. the steering wheel grabbed.
pub(crate) fn pulse(hand: usize, amplitude: f32, ms: u32) {
    PULSES.lock().unwrap_or_else(|e| e.into_inner())[hand.min(1)] = Some((amplitude, ms));
}

/// The title set its pad's motors (0..65535): felt on the controllers (`VICTORY_VR_HAPTICS`, gain, default 1; 0 = off).
pub(crate) fn rumble(low: u16, high: u16) {
    *RUMBLE.lock().unwrap_or_else(|e| e.into_inner()) = (low, high, Some(std::time::Instant::now()));
}

/// Session 33: the title's last high motor (0..65535), for the shots (`shoot.rs`).
pub(crate) fn rumble_high() -> u16 {
    RUMBLE.lock().unwrap_or_else(|e| e.into_inner()).1
}

fn haptic_gain() -> f32 {
    // s33 `ui`: live (0 = off).
    super::settings::num(super::settings::HAPTICS)
}

/// `VICTORY_VR_PUNCH`: the button a swing presses (`b` default, `a`, `rt` = the right trigger:
/// `u32::MAX`), `0` = off.
fn punch_button() -> Option<u32> {
    // Session 28: X by default: under GTA VI's Default pad scheme X is melee and B crouches (larp's keyboard profile,
    // `mouse.rs` CLASSIC_PRESET notes). s33 `ui`: live, the menu's Controls page (choice index).
    match super::settings::choice(super::settings::PUNCH) {
        0 => None,
        2 => Some(BUTTON_B),
        3 => Some(BUTTON_A),
        4 => Some(u32::MAX),
        _ => Some(BUTTON_X),
    }
}

fn punch_speed() -> f32 {
    static V: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *V.get_or_init(|| std::env::var("VICTORY_VR_PUNCH_SPEED").ok().and_then(|v| v.parse().ok()).unwrap_or(2.2))
}

/// `VICTORY_VR_WHEEL` (default 1): both grips held = a steering wheel on the left stick.
fn wheel_on() -> bool {
    super::settings::flag(super::settings::WHEEL)
}

/// `VICTORY_VR_POINT_AIM`: while aiming (LT), the right controller aims. `1` (default): its
/// angle against the head drives the right stick; `ray`: true pointer aim (the title's
/// gameplay camera frame is turned onto the controller's ray, vrscan.rs); `0`: off.
fn point_aim_mode() -> u8 {
    // Session 27: `ray` (true pointer aim, `play.rs` + `cam.rs`) is the default; `stick` = the old joystick
    // emulation below (it turned the view without end while LT was held: user report 2026-12-07).
    super::play::point_aim_mode()
}

/// The right controller's ray against the head (radians: yaw right, pitch up) while aiming
/// with `VICTORY_VR_POINT_AIM=ray`; `None` when not aiming (or older than 200 ms).
static RAY: std::sync::Mutex<Option<(std::time::Instant, (f32, f32))>> =
    std::sync::Mutex::new(None);
pub(crate) fn aim_ray() -> Option<(f32, f32)> {
    let r = *RAY.lock().unwrap_or_else(|e| e.into_inner());
    r.filter(|(at, _)| at.elapsed() < std::time::Duration::from_millis(200))
        .map(|(_, r)| r)
}

// ---- Session 28: hand tracking (XR_EXT_hand_tracking) ----

static HAND_EXT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The hand trackers (left, right), made at the first read; `Some([0, 0])` = could not be made.
static TRACKERS: std::sync::Mutex<Option<[u64; 2]>> = std::sync::Mutex::new(None);
/// The latest tracked joints per hand (LOCAL space: position, radius), when active.
pub(crate) type Joints = [([f32; 3], f32); 26];
static JOINTS: std::sync::Mutex<(Option<std::time::Instant>, [Option<Joints>; 2])> =
    std::sync::Mutex::new((None, [None; 2]));

/// The tracked joints of each hand (XR_EXT_hand_tracking order: palm, wrist, thumb x4, index x5, middle x5, ring x5,
/// little x5), if active in the last 150 ms.
pub(crate) fn joints() -> [Option<Joints>; 2] {
    let j = JOINTS.lock().unwrap_or_else(|e| e.into_inner());
    if j.0.is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(150)) { j.1 } else { [None; 2] }
}

impl Xr {
    fn locate_joints(&self, time: i64) {
        use std::sync::atomic::Ordering::Relaxed;
        if !HAND_EXT.load(Relaxed) {
            return;
        }
        #[repr(C)]
        struct CreateInfo {
            ty: u32,
            next: usize,
            hand: u32,
            set: u32,
        }
        #[repr(C)]
        struct LocateInfo {
            ty: u32,
            next: usize,
            base: u64,
            time: i64,
        }
        #[repr(C)]
        #[derive(Clone, Copy, Default)]
        struct JointLocation {
            flags: u64,
            pose: Posef,
            radius: f32,
        }
        #[repr(C)]
        struct Locations {
            ty: u32,
            next: usize,
            active: u32,
            count: u32,
            joints: *mut JointLocation,
        }
        let trackers = {
            let mut t = TRACKERS.lock().unwrap_or_else(|e| e.into_inner());
            if t.is_none() {
                let mut made = [0u64; 2];
                if let Some(create) =
                    self.f::<unsafe extern "system" fn(u64, *const CreateInfo, *mut u64) -> XrResult>(c"xrCreateHandTrackerEXT")
                {
                    for (i, slot) in made.iter_mut().enumerate() {
                        let ci = CreateInfo { ty: 1_000_051_001, next: 0, hand: i as u32 + 1, set: 0 };
                        // SAFETY: OpenXR call with structures that outlive it.
                        let r = unsafe { create(self.session, &ci, slot) };
                        if r < 0 {
                            tracing::info!(hand = i, r, "VR: hand tracker not made (drawn hands from the controller inputs)");
                            *slot = 0;
                        }
                    }
                }
                tracing::info!(?made, "VR: hand trackers (XR_EXT_hand_tracking)");
                *t = Some(made);
            }
            t.unwrap_or([0; 2])
        };
        let Some(locate) = self
            .f::<unsafe extern "system" fn(u64, *const LocateInfo, *mut Locations) -> XrResult>(c"xrLocateHandJointsEXT")
        else {
            return;
        };
        let mut out = [None; 2];
        for (i, &tracker) in trackers.iter().enumerate() {
            if tracker == 0 {
                continue;
            }
            let mut joints = [JointLocation::default(); 26];
            let mut l = Locations { ty: 1_000_051_003, next: 0, active: 0, count: 26, joints: joints.as_mut_ptr() };
            let info = LocateInfo { ty: 1_000_051_002, next: 0, base: self.space, time };
            // SAFETY: OpenXR call with structures that outlive it.
            let r = unsafe { locate(tracker, &info, &mut l) };
            // Every joint's position valid (flag 0x2).
            if r >= 0 && l.active != 0 && joints.iter().all(|j| j.flags & 0x2 != 0) {
                out[i] = Some(std::array::from_fn(|k| (joints[k].pose.position, joints[k].radius.clamp(0.004, 0.03))));
                // Orientation valid (flag 0x1) on the palm and wrist: Jason's hand takes the tracked hand's.
                let ok = joints[0].flags & 0x1 != 0 && joints[1].flags & 0x1 != 0;
                TRACKED_RAW.lock().unwrap_or_else(|e| e.into_inner())[i] = ok.then(|| {
                    let p = |k: usize| joints[k].pose.position;
                    TrackedHand { palm: joints[0].pose, wrist: joints[1].pose, curl: finger_curls(&p) }
                });
            }
        }
        // Session 30: the wrist and palm poses (orientation too) and each finger's curl, for Jason's own hands.
        let mut tracked: [Option<TrackedHand>; 2] = [None; 2];
        for (i, &tracker) in trackers.iter().enumerate() {
            if tracker == 0 || out[i].is_none() {
                continue;
            }
            let _ = tracker;
            tracked[i] = TRACKED_RAW.lock().unwrap_or_else(|e| e.into_inner())[i];
        }
        *TRACKED.lock().unwrap_or_else(|e| e.into_inner()) = (Some(std::time::Instant::now()), tracked);
        static LOGGED: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
        let bits = u8::from(out[0].is_some()) | (u8::from(out[1].is_some()) << 1);
        if LOGGED.swap(bits | 4, Relaxed) != (bits | 4) {
            tracing::info!(left = out[0].is_some(), right = out[1].is_some(), "VR: hand tracking joints active");
        }
        *JOINTS.lock().unwrap_or_else(|e| e.into_inner()) = (Some(std::time::Instant::now()), out);
    }
}

/// Session 30: a tracked hand (XR_EXT_hand_tracking, LOCAL space): the palm and wrist poses (OpenXR joint axes: -z
/// along the hand toward the fingers, +y out of the back of the hand) and each finger's curl (0 straight .. 1 a fist;
/// thumb, index, middle, ring, little).
#[derive(Clone, Copy, Debug)]
pub(crate) struct TrackedHand {
    pub palm: Posef,
    pub wrist: Posef,
    pub curl: [f32; 5],
}
static TRACKED_RAW: std::sync::Mutex<[Option<TrackedHand>; 2]> = std::sync::Mutex::new([None; 2]);
static TRACKED: std::sync::Mutex<(Option<std::time::Instant>, [Option<TrackedHand>; 2])> =
    std::sync::Mutex::new((None, [None; 2]));

/// The tracked hands, if active in the last 150 ms (`VICTORY_VR_HAND_TRACKING=0`: never).
pub(crate) fn tracked_hands() -> [Option<TrackedHand>; 2] {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var("VICTORY_VR_HAND_TRACKING").map_or(true, |v| v.trim() != "0")) {
        return [None; 2];
    }
    let t = TRACKED.lock().unwrap_or_else(|e| e.into_inner());
    if t.0.is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(150)) { t.1 } else { [None; 2] }
}

/// Each finger's curl from the joint positions: the sum of its joints' bends against a fist's (thumb 1.2 rad over two
/// joints; fingers 3.95 rad over three: knuckle 1.35, middle 1.6, end 1.0).
fn finger_curls(p: &dyn Fn(usize) -> [f32; 3]) -> [f32; 5] {
    let dir = |a: usize, b: usize| -> Option<[f32; 3]> {
        let (pa, pb) = (p(a), p(b));
        let v = [pb[0] - pa[0], pb[1] - pa[1], pb[2] - pa[2]];
        let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        (l > 1e-4).then(|| v.map(|x| x / l))
    };
    let bend = |a: usize, b: usize, c: usize| -> f32 {
        match (dir(a, b), dir(b, c)) {
            (Some(u), Some(v)) => (u[0] * v[0] + u[1] * v[1] + u[2] * v[2]).clamp(-1.0, 1.0).acos(),
            _ => 0.0,
        }
    };
    // XR_EXT_hand_tracking joints: 0 palm, 1 wrist, thumb 2..5 (metacarpal, proximal, distal, tip), index 6..10,
    // middle 11..15, ring 16..20, little 21..25 (metacarpal, proximal, intermediate, distal, tip).
    let thumb = (bend(2, 3, 4) + bend(3, 4, 5)) / 1.2;
    let finger = |m: usize| (bend(m, m + 1, m + 2) + bend(m + 1, m + 2, m + 3) + bend(m + 2, m + 3, m + 4) - 0.15) / 3.8;
    [thumb, finger(6), finger(11), finger(16), finger(21)].map(|c| c.clamp(0.0, 1.0))
}

// ---- Session 28: the input script as a controller (checks) ----

static SCRIPT: std::sync::Mutex<Option<(std::time::Instant, VrPad)>> = std::sync::Mutex::new(None);

/// `VICTORY_VR_SCRIPT=1`: the input script's pad goes through the controllers' mapping.
pub fn script_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_VR_SCRIPT").is_ok_and(|v| v == "1"))
}

/// larp-hle: the script's pad this poll (buttons, triggers, sticks).
pub fn feed_script(pad: VrPad) {
    *SCRIPT.lock().unwrap_or_else(|e| e.into_inner()) = Some((std::time::Instant::now(), pad));
}

fn script_pad() -> Option<VrPad> {
    if !script_on() {
        return None;
    }
    let s = *SCRIPT.lock().unwrap_or_else(|e| e.into_inner());
    s.filter(|(at, _)| at.elapsed() < std::time::Duration::from_millis(200)).map(|(_, p)| p)
}
