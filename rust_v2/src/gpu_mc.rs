use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use crate::grid::{GridInfo, INF_DIST, MAX_AGENTS, MAX_CELLS};
use crate::repr::RoadScenario;
use crate::wire::{MatchConfig, OpponentTeamObs};

const GPU_SCENARIOS: usize = 2048;
const CPU_SCENARIOS: usize = 256;
const GPU_MAX_HORIZ: i32 = 96;
const CPU_MAX_HORIZ: i32 = 64;
const MAX_SPAWNS_GPU: usize = 24;
const MAX_SPAWNS_CPU: usize = 10;
const HIST_BINS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McBackendUsed {
    OpenClGpu,
    Avx2Cpu,
}

#[derive(Clone)]
pub struct CrowdMcSummary {
    pub backend: McBackendUsed,
    pub num_scenarios: usize,
    pub elapsed_ms: f64,
    pub p50_stays: [f32; MAX_CELLS],
    pub p75_stays: [f32; MAX_CELLS],
    pub p90_stays: [f32; MAX_CELLS],
    pub p_busy: [f32; MAX_CELLS],
    pub p_jam: [f32; MAX_CELLS],
    pub scenarios: [RoadScenario; 3],
}

impl CrowdMcSummary {
    fn new_boxed(
        backend: McBackendUsed,
        num_scenarios: usize,
        grid: &GridInfo,
        cfg: &MatchConfig,
    ) -> Box<Self> {
        let mut s = Box::new(Self {
            backend,
            num_scenarios,
            elapsed_ms: 0.0,
            p50_stays: [0.0; MAX_CELLS],
            p75_stays: [0.0; MAX_CELLS],
            p90_stays: [0.0; MAX_CELLS],
            p_busy: [0.0; MAX_CELLS],
            p_jam: [0.0; MAX_CELLS],
            scenarios: [RoadScenario::default(); 3],
        });
        let num_cells = cfg.num_cells.min(MAX_CELLS);
        for c in 0..num_cells {
            let base_cost = if cfg.is_road.get(c).copied().unwrap_or(0) != 0 {
                1u8
            } else {
                grid.step_cost[c]
            };
            s.scenarios[0].step_cost_x4[c] = base_cost;
            s.scenarios[1].step_cost_x4[c] = base_cost;
            s.scenarios[2].step_cost_x4[c] = base_cost;
        }
        s
    }
}

// ======================= DYNAMIC WIN32 OPENCL 1.2 ENGINE =======================

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryA(lp_lib_file_name: *const u8) -> *mut c_void;
    fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *mut c_void;
    fn FreeLibrary(h_lib_module: *mut c_void) -> i32;
}

const CL_SUCCESS: i32 = 0;
const CL_FALSE: u32 = 0;
const CL_TRUE: u32 = 1;
const CL_DEVICE_TYPE_GPU: u64 = 1 << 2; // 4
const CL_DEVICE_VENDOR_ID: u32 = 0x1001;
const CL_DEVICE_MAX_COMPUTE_UNITS: u32 = 0x1002;
const CL_DEVICE_NAME: u32 = 0x102B;
const CL_CONTEXT_PLATFORM: isize = 0x1084;
const CL_MEM_WRITE_ONLY: u64 = 1 << 1;
const CL_MEM_READ_ONLY: u64 = 1 << 2;

type FnClGetPlatformIDs = unsafe extern "system" fn(u32, *mut *mut c_void, *mut u32) -> i32;
type FnClGetDeviceIDs =
    unsafe extern "system" fn(*mut c_void, u64, u32, *mut *mut c_void, *mut u32) -> i32;
type FnClGetDeviceInfo =
    unsafe extern "system" fn(*mut c_void, u32, usize, *mut c_void, *mut usize) -> i32;
type FnClCreateContext = unsafe extern "system" fn(
    *const isize,
    u32,
    *const *mut c_void,
    *const c_void,
    *mut c_void,
    *mut i32,
) -> *mut c_void;
type FnClCreateCommandQueue =
    unsafe extern "system" fn(*mut c_void, *mut c_void, u64, *mut i32) -> *mut c_void;
type FnClCreateProgramWithSource = unsafe extern "system" fn(
    *mut c_void,
    u32,
    *const *const u8,
    *const usize,
    *mut i32,
) -> *mut c_void;
type FnClBuildProgram = unsafe extern "system" fn(
    *mut c_void,
    u32,
    *const *mut c_void,
    *const u8,
    *const c_void,
    *mut c_void,
) -> i32;
type FnClCreateKernel = unsafe extern "system" fn(*mut c_void, *const u8, *mut i32) -> *mut c_void;
type FnClCreateBuffer =
    unsafe extern "system" fn(*mut c_void, u64, usize, *mut c_void, *mut i32) -> *mut c_void;
type FnClSetKernelArg =
    unsafe extern "system" fn(*mut c_void, u32, usize, *const c_void) -> i32;
type FnClEnqueueWriteBuffer = unsafe extern "system" fn(
    *mut c_void,
    *mut c_void,
    u32,
    usize,
    usize,
    *const c_void,
    u32,
    *const *mut c_void,
    *mut *mut c_void,
) -> i32;
type FnClEnqueueNDRangeKernel = unsafe extern "system" fn(
    *mut c_void,
    *mut c_void,
    u32,
    *const usize,
    *const usize,
    *const usize,
    u32,
    *const *mut c_void,
    *mut *mut c_void,
) -> i32;
type FnClEnqueueReadBuffer = unsafe extern "system" fn(
    *mut c_void,
    *mut c_void,
    u32,
    usize,
    usize,
    *mut c_void,
    u32,
    *const *mut c_void,
    *mut *mut c_void,
) -> i32;
type FnClReleaseObj = unsafe extern "system" fn(*mut c_void) -> i32;

const OPENCL_CROWD_MC_KERNEL: &str = r#"
__kernel void hexudon_crowd_mc(
    __global const int* restrict neigh,
    __global const uchar* restrict step_cost,
    __global const float* restrict cell_attract,
    __global const int* restrict spawn_cells,
    __global const short* restrict cell_to_road,
    const int num_spawns,
    const int num_roads,
    const int sim_horiz_steps,
    const int num_cells,
    const uint seed_lo,
    __global ushort* restrict out_stays
) {
    __local uchar s_stays[768 * 32];
    __local short s_road[1024];
    __local uchar s_sc[1024];

    const int lid = (int)get_local_id(0);
    const int lsz = (int)get_local_size(0);
    const int gid = (int)get_global_id(0);
    const int local_roads = num_roads < 768 ? num_roads : 768;

    for (int i = lid; i < num_cells; i += lsz) {
        s_sc[i] = step_cost[i];
        s_road[i] = cell_to_road[i];
    }
    for (int r = 0; r < local_roads; ++r) {
        s_stays[r * 32 + lid] = (uchar)0;
    }
    if (gid < 2048) {
        for (int r = 768; r < num_roads; ++r) {
            out_stays[r * 2048 + gid] = (ushort)0;
        }
    }
    barrier(CLK_LOCAL_MEM_FENCE);

    if (gid >= 2048 || num_roads <= 0) {
        return;
    }

    uint rng = seed_lo ^ ((uint)(gid + 1) * 2654435761u);
    rng ^= rng >> 16;
    rng *= 2246822507u;
    rng ^= rng >> 13;
    if (rng == 0u) {
        rng = 1u;
    }

    for (int s = 0; s < num_spawns; ++s) {
        int cur = spawn_cells[s];
        if (cur < 0 || cur >= num_cells) {
            continue;
        }
        int prev1 = -1;
        int t = 0;
        while (t < sim_horiz_steps) {
            int sc = (int)s_sc[cur];
            if (sc <= 0) {
                break;
            }

            int base = cur * 6;
            int nb0 = neigh[base + 0];
            int nb1 = neigh[base + 1];
            int nb2 = neigh[base + 2];
            int nb3 = neigh[base + 3];
            int nb4 = neigh[base + 4];
            int nb5 = neigh[base + 5];

            float w0 = 0.0f, w1 = 0.0f, w2 = 0.0f, w3 = 0.0f, w4 = 0.0f, w5 = 0.0f;
            int last_valid = -1;

            if (nb0 >= 0) { uchar c0 = s_sc[nb0]; if (c0 > (uchar)0) { w0 = cell_attract[nb0] * native_recip((float)c0) * (nb0 == prev1 ? 0.0625f : 1.0f); last_valid = nb0; } }
            if (nb1 >= 0) { uchar c1 = s_sc[nb1]; if (c1 > (uchar)0) { w1 = cell_attract[nb1] * native_recip((float)c1) * (nb1 == prev1 ? 0.0625f : 1.0f); last_valid = nb1; } }
            if (nb2 >= 0) { uchar c2 = s_sc[nb2]; if (c2 > (uchar)0) { w2 = cell_attract[nb2] * native_recip((float)c2) * (nb2 == prev1 ? 0.0625f : 1.0f); last_valid = nb2; } }
            if (nb3 >= 0) { uchar c3 = s_sc[nb3]; if (c3 > (uchar)0) { w3 = cell_attract[nb3] * native_recip((float)c3) * (nb3 == prev1 ? 0.0625f : 1.0f); last_valid = nb3; } }
            if (nb4 >= 0) { uchar c4 = s_sc[nb4]; if (c4 > (uchar)0) { w4 = cell_attract[nb4] * native_recip((float)c4) * (nb4 == prev1 ? 0.0625f : 1.0f); last_valid = nb4; } }
            if (nb5 >= 0) { uchar c5 = s_sc[nb5]; if (c5 > (uchar)0) { w5 = cell_attract[nb5] * native_recip((float)c5) * (nb5 == prev1 ? 0.0625f : 1.0f); last_valid = nb5; } }

            if (last_valid < 0) {
                int rem = sim_horiz_steps - t;
                int r_cur = (int)s_road[cur];
                if (r_cur >= 0) {
                    if (r_cur < 768) {
                        int idx = r_cur * 32 + lid;
                        int nv = (int)s_stays[idx] + rem;
                        s_stays[idx] = (uchar)(nv < 63 ? nv : 63);
                    } else {
                        int gidx = r_cur * 2048 + gid;
                        int nv = (int)out_stays[gidx] + rem;
                        out_stays[gidx] = (ushort)(nv < 63 ? nv : 63);
                    }
                }
                break;
            }

            float c1_sum = w0 + w1;
            float c2_sum = c1_sum + w2;
            float c3_sum = c2_sum + w3;
            float c4_sum = c3_sum + w4;
            float w_sum  = c4_sum + w5;

            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            float u = (float)(rng & 0x00FFFFFFu) * (1.0f / 16777216.0f) * w_sum;

            int chosen = last_valid;
            if (w0 > 0.0f && u <= w0) {
                chosen = nb0;
            } else if (w1 > 0.0f && u <= c1_sum) {
                chosen = nb1;
            } else if (w2 > 0.0f && u <= c2_sum) {
                chosen = nb2;
            } else if (w3 > 0.0f && u <= c3_sum) {
                chosen = nb3;
            } else if (w4 > 0.0f && u <= c4_sum) {
                chosen = nb4;
            }

            if (t + sc <= sim_horiz_steps) {
                if (sc > 1) {
                    int r_cur = (int)s_road[cur];
                    if (r_cur >= 0) {
                        if (r_cur < 768) {
                            int idx = r_cur * 32 + lid;
                            int nv = (int)s_stays[idx] + (sc - 1);
                            s_stays[idx] = (uchar)(nv < 63 ? nv : 63);
                        } else {
                            int gidx = r_cur * 2048 + gid;
                            int nv = (int)out_stays[gidx] + (sc - 1);
                            out_stays[gidx] = (ushort)(nv < 63 ? nv : 63);
                        }
                    }
                }
                int r_nxt = (int)s_road[chosen];
                if (r_nxt >= 0) {
                    if (r_nxt < 768) {
                        int idx = r_nxt * 32 + lid;
                        uchar cur_v = s_stays[idx];
                        if (cur_v < (uchar)63) {
                            s_stays[idx] = (uchar)(cur_v + (uchar)1);
                        }
                    } else {
                        int gidx = r_nxt * 2048 + gid;
                        ushort cur_v = out_stays[gidx];
                        if (cur_v < (ushort)63) {
                            out_stays[gidx] = (ushort)(cur_v + (ushort)1);
                        }
                    }
                }
                t += sc;
                prev1 = cur;
                cur = chosen;
            } else {
                int rem = sim_horiz_steps - t;
                int r_cur = (int)s_road[cur];
                if (r_cur >= 0) {
                    if (r_cur < 768) {
                        int idx = r_cur * 32 + lid;
                        int nv = (int)s_stays[idx] + rem;
                        s_stays[idx] = (uchar)(nv < 63 ? nv : 63);
                    } else {
                        int gidx = r_cur * 2048 + gid;
                        int nv = (int)out_stays[gidx] + rem;
                        out_stays[gidx] = (ushort)(nv < 63 ? nv : 63);
                    }
                }
                break;
            }
        }
    }

    for (int r = 0; r < local_roads; ++r) {
        out_stays[r * 2048 + gid] = (ushort)s_stays[r * 32 + lid];
    }
}
"#;

struct OpenClApi {
    h_mod: *mut c_void,
    cl_get_platform_ids: FnClGetPlatformIDs,
    cl_get_device_ids: FnClGetDeviceIDs,
    cl_get_device_info: FnClGetDeviceInfo,
    cl_create_context: FnClCreateContext,
    cl_create_command_queue: FnClCreateCommandQueue,
    cl_create_program_with_source: FnClCreateProgramWithSource,
    cl_build_program: FnClBuildProgram,
    cl_create_kernel: FnClCreateKernel,
    cl_create_buffer: FnClCreateBuffer,
    cl_set_kernel_arg: FnClSetKernelArg,
    cl_enqueue_write_buffer: FnClEnqueueWriteBuffer,
    cl_enqueue_nd_range_kernel: FnClEnqueueNDRangeKernel,
    cl_enqueue_read_buffer: FnClEnqueueReadBuffer,
    cl_release_kernel: FnClReleaseObj,
    cl_release_program: FnClReleaseObj,
    cl_release_mem_object: FnClReleaseObj,
    cl_release_command_queue: FnClReleaseObj,
    cl_release_context: FnClReleaseObj,
}

impl OpenClApi {
    #[cfg(windows)]
    unsafe fn load() -> Option<Self> {
        let h_mod = LoadLibraryA(b"OpenCL.dll\0".as_ptr());
        if h_mod.is_null() {
            return None;
        }
        macro_rules! sym {
            ($name:literal, $ty:ty) => {{
                let p = GetProcAddress(h_mod, concat!($name, "\0").as_ptr());
                if p.is_null() {
                    FreeLibrary(h_mod);
                    return None;
                }
                std::mem::transmute::<*mut c_void, $ty>(p)
            }};
        }

        Some(Self {
            h_mod,
            cl_get_platform_ids: sym!("clGetPlatformIDs", FnClGetPlatformIDs),
            cl_get_device_ids: sym!("clGetDeviceIDs", FnClGetDeviceIDs),
            cl_get_device_info: sym!("clGetDeviceInfo", FnClGetDeviceInfo),
            cl_create_context: sym!("clCreateContext", FnClCreateContext),
            cl_create_command_queue: sym!("clCreateCommandQueue", FnClCreateCommandQueue),
            cl_create_program_with_source: sym!(
                "clCreateProgramWithSource",
                FnClCreateProgramWithSource
            ),
            cl_build_program: sym!("clBuildProgram", FnClBuildProgram),
            cl_create_kernel: sym!("clCreateKernel", FnClCreateKernel),
            cl_create_buffer: sym!("clCreateBuffer", FnClCreateBuffer),
            cl_set_kernel_arg: sym!("clSetKernelArg", FnClSetKernelArg),
            cl_enqueue_write_buffer: sym!("clEnqueueWriteBuffer", FnClEnqueueWriteBuffer),
            cl_enqueue_nd_range_kernel: sym!("clEnqueueNDRangeKernel", FnClEnqueueNDRangeKernel),
            cl_enqueue_read_buffer: sym!("clEnqueueReadBuffer", FnClEnqueueReadBuffer),
            cl_release_kernel: sym!("clReleaseKernel", FnClReleaseObj),
            cl_release_program: sym!("clReleaseProgram", FnClReleaseObj),
            cl_release_mem_object: sym!("clReleaseMemObject", FnClReleaseObj),
            cl_release_command_queue: sym!("clReleaseCommandQueue", FnClReleaseObj),
            cl_release_context: sym!("clReleaseContext", FnClReleaseObj),
        })
    }

    #[cfg(not(windows))]
    unsafe fn load() -> Option<Self> {
        None
    }
}

struct OpenClRunner {
    api: OpenClApi,
    device_name: String,
    context: *mut c_void,
    queue: *mut c_void,
    program: *mut c_void,
    kernel: *mut c_void,
    buf_neigh: *mut c_void,
    buf_step_cost: *mut c_void,
    buf_cell_attract: *mut c_void,
    buf_spawn_cells: *mut c_void,
    buf_cell_to_road: *mut c_void,
    buf_out_stays: *mut c_void,
    host_neigh: Vec<i32>,
    host_step_cost: Vec<u8>,
    host_cell_attract: Vec<f32>,
    host_spawn_cells: Vec<i32>,
    host_cell_to_road: Vec<i16>,
    readback_stays: Vec<u16>,
}

// SAFETY: All accesses to `OpenClRunner` handles and host staging buffers are serialized by `Mutex<OpenClRunner>`.
unsafe impl Send for OpenClRunner {}

impl Drop for OpenClRunner {
    fn drop(&mut self) {
        unsafe {
            if !self.buf_out_stays.is_null() {
                (self.api.cl_release_mem_object)(self.buf_out_stays);
            }
            if !self.buf_cell_to_road.is_null() {
                (self.api.cl_release_mem_object)(self.buf_cell_to_road);
            }
            if !self.buf_spawn_cells.is_null() {
                (self.api.cl_release_mem_object)(self.buf_spawn_cells);
            }
            if !self.buf_cell_attract.is_null() {
                (self.api.cl_release_mem_object)(self.buf_cell_attract);
            }
            if !self.buf_step_cost.is_null() {
                (self.api.cl_release_mem_object)(self.buf_step_cost);
            }
            if !self.buf_neigh.is_null() {
                (self.api.cl_release_mem_object)(self.buf_neigh);
            }
            if !self.kernel.is_null() {
                (self.api.cl_release_kernel)(self.kernel);
            }
            if !self.program.is_null() {
                (self.api.cl_release_program)(self.program);
            }
            if !self.queue.is_null() {
                (self.api.cl_release_command_queue)(self.queue);
            }
            if !self.context.is_null() {
                (self.api.cl_release_context)(self.context);
            }
            #[cfg(windows)]
            if !self.api.h_mod.is_null() {
                FreeLibrary(self.api.h_mod);
            }
        }
    }
}

impl OpenClRunner {
    fn try_init() -> Option<Self> {
        unsafe {
            let api = OpenClApi::load()?;

            let mut num_platforms = 0u32;
            if (api.cl_get_platform_ids)(0, std::ptr::null_mut(), &mut num_platforms) != CL_SUCCESS
                || num_platforms == 0
            {
                #[cfg(windows)]
                FreeLibrary(api.h_mod);
                return None;
            }
            let cap_plat = num_platforms.min(16);
            let mut platforms = [std::ptr::null_mut(); 16];
            if (api.cl_get_platform_ids)(cap_plat, platforms.as_mut_ptr(), &mut num_platforms)
                != CL_SUCCESS
            {
                #[cfg(windows)]
                FreeLibrary(api.h_mod);
                return None;
            }

            let mut best_plat: *mut c_void = std::ptr::null_mut();
            let mut best_dev: *mut c_void = std::ptr::null_mut();
            let mut best_score: u64 = 0;
            let mut best_name = String::new();

            for &plat in platforms.iter().take(cap_plat as usize) {
                if plat.is_null() {
                    continue;
                }
                let mut num_devs = 0u32;
                if (api.cl_get_device_ids)(
                    plat,
                    CL_DEVICE_TYPE_GPU,
                    0,
                    std::ptr::null_mut(),
                    &mut num_devs,
                ) != CL_SUCCESS
                    || num_devs == 0
                {
                    continue;
                }
                let cap_dev = num_devs.min(16);
                let mut devs = [std::ptr::null_mut(); 16];
                if (api.cl_get_device_ids)(
                    plat,
                    CL_DEVICE_TYPE_GPU,
                    cap_dev,
                    devs.as_mut_ptr(),
                    &mut num_devs,
                ) != CL_SUCCESS
                {
                    continue;
                }

                for &dev in devs.iter().take(cap_dev as usize) {
                    if dev.is_null() {
                        continue;
                    }
                    let mut vendor_id = 0u32;
                    let _ = (api.cl_get_device_info)(
                        dev,
                        CL_DEVICE_VENDOR_ID,
                        std::mem::size_of::<u32>(),
                        &mut vendor_id as *mut u32 as *mut c_void,
                        std::ptr::null_mut(),
                    );
                    let mut cu = 0u32;
                    let _ = (api.cl_get_device_info)(
                        dev,
                        CL_DEVICE_MAX_COMPUTE_UNITS,
                        std::mem::size_of::<u32>(),
                        &mut cu as *mut u32 as *mut c_void,
                        std::ptr::null_mut(),
                    );
                    let mut name_buf = [0u8; 256];
                    let mut name_len = 0usize;
                    let _ = (api.cl_get_device_info)(
                        dev,
                        CL_DEVICE_NAME,
                        name_buf.len() - 1,
                        name_buf.as_mut_ptr() as *mut c_void,
                        &mut name_len,
                    );
                    let end = name_buf
                        .iter()
                        .take(name_len.min(name_buf.len()))
                        .position(|&b| b == 0)
                        .unwrap_or_else(|| name_len.min(name_buf.len()));
                    let dev_name = String::from_utf8_lossy(&name_buf[..end]).trim().to_string();

                    let vendor_tier: u64 = if vendor_id == 0x10DE {
                        3_000_000
                    } else if vendor_id == 0x1002 {
                        2_000_000
                    } else {
                        1_000_000
                    };
                    let score = vendor_tier + (cu as u64);
                    if best_dev.is_null() || score > best_score {
                        best_plat = plat;
                        best_dev = dev;
                        best_score = score;
                        best_name = dev_name;
                    }
                }
            }

            if best_dev.is_null() || best_plat.is_null() {
                #[cfg(windows)]
                FreeLibrary(api.h_mod);
                return None;
            }

            let mut runner = Self {
                api,
                device_name: best_name,
                context: std::ptr::null_mut(),
                queue: std::ptr::null_mut(),
                program: std::ptr::null_mut(),
                kernel: std::ptr::null_mut(),
                buf_neigh: std::ptr::null_mut(),
                buf_step_cost: std::ptr::null_mut(),
                buf_cell_attract: std::ptr::null_mut(),
                buf_spawn_cells: std::ptr::null_mut(),
                buf_cell_to_road: std::ptr::null_mut(),
                buf_out_stays: std::ptr::null_mut(),
                host_neigh: vec![-1i32; MAX_CELLS * 6],
                host_step_cost: vec![0u8; MAX_CELLS],
                host_cell_attract: vec![0.0f32; MAX_CELLS],
                host_spawn_cells: vec![-1i32; 128],
                host_cell_to_road: vec![-1i16; MAX_CELLS],
                readback_stays: vec![0u16; GPU_SCENARIOS * MAX_CELLS],
            };

            let props: [isize; 3] = [CL_CONTEXT_PLATFORM, best_plat as isize, 0];
            let mut err = 0i32;
            runner.context = (runner.api.cl_create_context)(
                props.as_ptr(),
                1,
                &best_dev,
                std::ptr::null(),
                std::ptr::null_mut(),
                &mut err,
            );
            if err != CL_SUCCESS || runner.context.is_null() {
                runner.context = std::ptr::null_mut();
                return None;
            }

            runner.queue =
                (runner.api.cl_create_command_queue)(runner.context, best_dev, 0, &mut err);
            if err != CL_SUCCESS || runner.queue.is_null() {
                runner.queue = std::ptr::null_mut();
                return None;
            }

            let src_ptr = OPENCL_CROWD_MC_KERNEL.as_ptr();
            let src_len = OPENCL_CROWD_MC_KERNEL.len();
            runner.program = (runner.api.cl_create_program_with_source)(
                runner.context,
                1,
                &src_ptr,
                &src_len,
                &mut err,
            );
            if err != CL_SUCCESS || runner.program.is_null() {
                runner.program = std::ptr::null_mut();
                return None;
            }

            if (runner.api.cl_build_program)(
                runner.program,
                1,
                &best_dev,
                b"-cl-fast-relaxed-math\0".as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
            ) != CL_SUCCESS
            {
                return None;
            }

            runner.kernel = (runner.api.cl_create_kernel)(
                runner.program,
                b"hexudon_crowd_mc\0".as_ptr(),
                &mut err,
            );
            if err != CL_SUCCESS || runner.kernel.is_null() {
                runner.kernel = std::ptr::null_mut();
                return None;
            }

            let alloc_buf = |flags: u64, bytes: usize| -> Option<*mut c_void> {
                let mut e = 0i32;
                let b = (runner.api.cl_create_buffer)(
                    runner.context,
                    flags,
                    bytes,
                    std::ptr::null_mut(),
                    &mut e,
                );
                if e == CL_SUCCESS && !b.is_null() {
                    Some(b)
                } else {
                    None
                }
            };

            runner.buf_neigh =
                alloc_buf(CL_MEM_READ_ONLY, MAX_CELLS * 6 * std::mem::size_of::<i32>())?;
            runner.buf_step_cost =
                alloc_buf(CL_MEM_READ_ONLY, MAX_CELLS * std::mem::size_of::<u8>())?;
            runner.buf_cell_attract =
                alloc_buf(CL_MEM_READ_ONLY, MAX_CELLS * std::mem::size_of::<f32>())?;
            runner.buf_spawn_cells =
                alloc_buf(CL_MEM_READ_ONLY, 128 * std::mem::size_of::<i32>())?;
            runner.buf_cell_to_road =
                alloc_buf(CL_MEM_READ_ONLY, MAX_CELLS * std::mem::size_of::<i16>())?;
            runner.buf_out_stays = alloc_buf(
                CL_MEM_WRITE_ONLY,
                GPU_SCENARIOS * MAX_CELLS * std::mem::size_of::<u16>(),
            )?;

            Some(runner)
        }
    }

    fn dispatch(
        &mut self,
        grid: &GridInfo,
        cell_attract: &[f32; MAX_CELLS],
        spawn_cells: &[i32],
        cell_to_road: &[i16; MAX_CELLS],
        num_roads: usize,
        horiz: i32,
        num_cells: usize,
        seed_lo: u32,
    ) -> bool {
        let nc = num_cells.min(MAX_CELLS);
        let ns = spawn_cells.len().min(128);
        let nr = num_roads.min(MAX_CELLS);
        if nr == 0 || ns == 0 || horiz <= 0 || nc == 0 {
            return true;
        }

        for c in 0..nc {
            let base = c * 6;
            self.host_neigh[base..base + 6].copy_from_slice(&grid.neigh[c]);
        }
        self.host_step_cost[..nc].copy_from_slice(&grid.step_cost[..nc]);
        self.host_cell_attract[..nc].copy_from_slice(&cell_attract[..nc]);
        self.host_spawn_cells[..ns].copy_from_slice(&spawn_cells[..ns]);
        self.host_cell_to_road[..nc].copy_from_slice(&cell_to_road[..nc]);

        unsafe {
            let write_nb = |buf: *mut c_void, ptr: *const c_void, bytes: usize| -> bool {
                (self.api.cl_enqueue_write_buffer)(
                    self.queue,
                    buf,
                    CL_FALSE,
                    0,
                    bytes,
                    ptr,
                    0,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                ) == CL_SUCCESS
            };

            if !write_nb(
                self.buf_neigh,
                self.host_neigh.as_ptr() as *const c_void,
                nc * 6 * std::mem::size_of::<i32>(),
            ) {
                return false;
            }
            if !write_nb(
                self.buf_step_cost,
                self.host_step_cost.as_ptr() as *const c_void,
                nc * std::mem::size_of::<u8>(),
            ) {
                return false;
            }
            if !write_nb(
                self.buf_cell_attract,
                self.host_cell_attract.as_ptr() as *const c_void,
                nc * std::mem::size_of::<f32>(),
            ) {
                return false;
            }
            if !write_nb(
                self.buf_spawn_cells,
                self.host_spawn_cells.as_ptr() as *const c_void,
                ns * std::mem::size_of::<i32>(),
            ) {
                return false;
            }
            if !write_nb(
                self.buf_cell_to_road,
                self.host_cell_to_road.as_ptr() as *const c_void,
                nc * std::mem::size_of::<i16>(),
            ) {
                return false;
            }

            let ns_i32 = ns as i32;
            let nr_i32 = nr as i32;
            let nc_i32 = nc as i32;
            let ptr_sz = std::mem::size_of::<*mut c_void>();
            let i32_sz = std::mem::size_of::<i32>();
            let u32_sz = std::mem::size_of::<u32>();

            let set_arg = |idx: u32, sz: usize, p: *const c_void| -> bool {
                (self.api.cl_set_kernel_arg)(self.kernel, idx, sz, p) == CL_SUCCESS
            };

            if !set_arg(0, ptr_sz, &self.buf_neigh as *const _ as *const c_void)
                || !set_arg(1, ptr_sz, &self.buf_step_cost as *const _ as *const c_void)
                || !set_arg(
                    2,
                    ptr_sz,
                    &self.buf_cell_attract as *const _ as *const c_void,
                )
                || !set_arg(
                    3,
                    ptr_sz,
                    &self.buf_spawn_cells as *const _ as *const c_void,
                )
                || !set_arg(
                    4,
                    ptr_sz,
                    &self.buf_cell_to_road as *const _ as *const c_void,
                )
                || !set_arg(5, i32_sz, &ns_i32 as *const _ as *const c_void)
                || !set_arg(6, i32_sz, &nr_i32 as *const _ as *const c_void)
                || !set_arg(7, i32_sz, &horiz as *const _ as *const c_void)
                || !set_arg(8, i32_sz, &nc_i32 as *const _ as *const c_void)
                || !set_arg(9, u32_sz, &seed_lo as *const _ as *const c_void)
                || !set_arg(10, ptr_sz, &self.buf_out_stays as *const _ as *const c_void)
            {
                return false;
            }

            let gws: usize = GPU_SCENARIOS;
            let lws: usize = 32;
            if (self.api.cl_enqueue_nd_range_kernel)(
                self.queue,
                self.kernel,
                1,
                std::ptr::null(),
                &gws,
                &lws,
                0,
                std::ptr::null(),
                std::ptr::null_mut(),
            ) != CL_SUCCESS
            {
                return false;
            }

            let read_bytes = nr * GPU_SCENARIOS * std::mem::size_of::<u16>();
            if (self.api.cl_enqueue_read_buffer)(
                self.queue,
                self.buf_out_stays,
                CL_TRUE,
                0,
                read_bytes,
                self.readback_stays.as_mut_ptr() as *mut c_void,
                0,
                std::ptr::null(),
                std::ptr::null_mut(),
            ) != CL_SUCCESS
            {
                return false;
            }
        }
        true
    }
}

static OPENCL_RUNNER: OnceLock<Option<Mutex<OpenClRunner>>> = OnceLock::new();

fn get_opencl_runner() -> Option<&'static Mutex<OpenClRunner>> {
    OPENCL_RUNNER
        .get_or_init(|| OpenClRunner::try_init().map(Mutex::new))
        .as_ref()
}

pub(crate) fn opencl_initialized() -> bool {
    OPENCL_RUNNER.get().is_some()
}

pub fn opencl_gpu_available() -> bool {
    get_opencl_runner().is_some()
}

pub fn opencl_gpu_device_name() -> Option<String> {
    let mtx = get_opencl_runner()?;
    let guard = mtx.lock().unwrap_or_else(|e| e.into_inner());
    Some(guard.device_name.clone())
}

// ======================= SHARED ATTRACTION, SPAWNS & HISTOGRAM =======================

fn mix_seed_lo(seed: u64) -> u32 {
    let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    let lo = ((z >> 32) as u32) ^ (z as u32);
    if lo == 0 {
        0xA5A5_5A5A
    } else {
        lo
    }
}

fn compute_cell_attraction(cfg: &MatchConfig, grid: &GridInfo) -> [f32; MAX_CELLS] {
    let num_cells = cfg.num_cells.min(MAX_CELLS);
    let mut dist = [INF_DIST; MAX_CELLS];
    let mut in_q = [0u8; MAX_CELLS];
    let mut ring = [0u16; MAX_CELLS];
    let mut q_head = 0usize;
    let mut q_tail = 0usize;
    let mut q_len = 0usize;

    let enqueue = |c: usize,
                       d: i32,
                       dist: &mut [i32; MAX_CELLS],
                       in_q: &mut [u8; MAX_CELLS],
                       ring: &mut [u16; MAX_CELLS],
                       q_head: &mut usize,
                       q_tail: &mut usize,
                       q_len: &mut usize| {
        dist[c] = d;
        if in_q[c] == 0 {
            in_q[c] = 1;
            // Small-Label-First (SLF) insertion keeps near-Dijkstra O(V) pops!
            if *q_len > 0 && d < dist[ring[*q_head] as usize] {
                *q_head = (*q_head + MAX_CELLS - 1) & (MAX_CELLS - 1);
                ring[*q_head] = c as u16;
            } else {
                ring[*q_tail] = c as u16;
                *q_tail = (*q_tail + 1) & (MAX_CELLS - 1);
            }
            *q_len += 1;
        }
    };

    let mut seeded = false;
    for s in 0..cfg.num_spots {
        if cfg.spot_stock.get(s).copied().unwrap_or(0) > 0 {
            let c_i32 = cfg.spot_cell[s];
            if c_i32 >= 0 && (c_i32 as usize) < num_cells {
                let c = c_i32 as usize;
                if grid.step_cost[c] > 0 && dist[c] > 0 {
                    enqueue(
                        c,
                        0,
                        &mut dist,
                        &mut in_q,
                        &mut ring,
                        &mut q_head,
                        &mut q_tail,
                        &mut q_len,
                    );
                    seeded = true;
                }
            }
        }
    }
    if !seeded {
        for s in 0..cfg.num_spots {
            let c_i32 = cfg.spot_cell[s];
            if c_i32 >= 0 && (c_i32 as usize) < num_cells {
                let c = c_i32 as usize;
                if grid.step_cost[c] > 0 && dist[c] > 0 {
                    enqueue(
                        c,
                        0,
                        &mut dist,
                        &mut in_q,
                        &mut ring,
                        &mut q_head,
                        &mut q_tail,
                        &mut q_len,
                    );
                }
            }
        }
    }

    while q_len > 0 {
        let u = ring[q_head] as usize;
        q_head = (q_head + 1) & (MAX_CELLS - 1);
        q_len -= 1;
        in_q[u] = 0;
        let du = dist[u];
        for dir in 0..6 {
            let nxt = grid.neigh[u][dir];
            if nxt >= 0 {
                let v = nxt as usize;
                let sc = grid.step_cost[v] as i32;
                if sc > 0 {
                    let nd = du + sc;
                    if nd < dist[v] {
                        enqueue(
                            v,
                            nd,
                            &mut dist,
                            &mut in_q,
                            &mut ring,
                            &mut q_head,
                            &mut q_tail,
                            &mut q_len,
                        );
                    }
                }
            }
        }
    }

    let mut attract = [1.0e-6f32; MAX_CELLS];
    for c in 0..num_cells {
        if grid.step_cost[c] > 0 {
            if dist[c] < INF_DIST {
                let d_clamped = dist[c].min(80) as f32;
                let spot_bonus = if cfg.cell_spot.get(c).copied().unwrap_or(-1) >= 0 {
                    1.25f32
                } else {
                    1.0f32
                };
                attract[c] = ((-0.45f32 * d_clamped).exp() * spot_bonus).max(1.0e-6f32);
            } else {
                attract[c] = 1.0e-4f32;
            }
        }
    }
    attract
}

fn build_spawn_plan(
    cfg: &MatchConfig,
    grid: &GridInfo,
    parsed_others: &[OpponentTeamObs],
    m_eff: f32,
    max_spawns: usize,
    seed_lo: u32,
) -> (Vec<i32>, f32) {
    let num_cells = cfg.num_cells.min(MAX_CELLS);
    let na = cfg.num_agents.clamp(1, MAX_AGENTS);

    let mut base_spawns: Vec<i32> = Vec::with_capacity(128);
    for team in parsed_others {
        for ag in &team.agents {
            if ag.pos >= 0 && (ag.pos as usize) < num_cells && grid.step_cost[ag.pos as usize] > 0 {
                base_spawns.push(ag.pos);
            }
        }
    }

    if base_spawns.is_empty() {
        for &pos in &cfg.agent_starts {
            if pos >= 0 && (pos as usize) < num_cells && grid.step_cost[pos as usize] > 0 {
                base_spawns.push(pos);
            }
        }
    }
    if base_spawns.is_empty() {
        return (Vec::new(), 1.0);
    }

    let desired_teams = (m_eff.ceil() as usize).max(1);
    let target_spawns = (desired_teams * na).clamp(base_spawns.len().min(max_spawns), max_spawns);

    let mut spawns = Vec::with_capacity(target_spawns);
    if base_spawns.len() <= target_spawns {
        while spawns.len() < target_spawns {
            let rem = target_spawns - spawns.len();
            let take = rem.min(base_spawns.len());
            spawns.extend_from_slice(&base_spawns[..take]);
        }
    } else {
        let offset = (seed_lo as usize) % base_spawns.len();
        for i in 0..target_spawns {
            let idx = (offset + (i * base_spawns.len()) / target_spawns) % base_spawns.len();
            spawns.push(base_spawns[idx]);
        }
    }

    let simulated_teams = ((spawns.len() as f32) / (na as f32)).max(0.25);
    (spawns, simulated_teams)
}

#[allow(clippy::too_many_arguments)]
fn reduce_road_stays_histogram(
    cfg: &MatchConfig,
    road_cells: &[usize],
    raw_stays: &[u16],
    num_scenarios: usize,
    m_eff: f32,
    simulated_teams: f32,
    day_steps: i32,
    sim_horiz_steps: i32,
    summary: &mut CrowdMcSummary,
) {
    if num_scenarios == 0 || road_cells.is_empty() || day_steps <= 0 || sim_horiz_steps <= 0 {
        return;
    }

    let scale = (m_eff.max(0.0) / simulated_teams.max(0.1))
        * ((day_steps as f32) / (sim_horiz_steps as f32));
    let players_f = (cfg.players.max(1)) as f32;
    let t_busy = (cfg.busy.max(0.0) as f32) * players_f;
    let t_jam = ((cfg.jammed.max(0.0) as f32) * players_f).max(t_busy);

    let idx_p50 = (num_scenarios * 50) / 100;
    let idx_p75 = (num_scenarios * 75) / 100;
    let idx_p90_start = ((num_scenarios * 90) / 100).min(num_scenarios - 1);
    let top_cnt = (num_scenarios - idx_p90_start).max(1) as f32;
    let inv_n = 1.0f32 / (num_scenarios as f32);

    let road_cost = |stays: f32| -> u8 {
        if stays >= t_jam {
            4
        } else if stays >= t_busy {
            2
        } else {
            1
        }
    };

    for (r_idx, &cell_c) in road_cells.iter().enumerate() {
        let slice = &raw_stays[r_idx * num_scenarios..(r_idx + 1) * num_scenarios];
        let bin_unit = scale;

        let mut hist = [0u32; HIST_BINS];
        for &v in slice {
            hist[(v as usize).min(HIST_BINS - 1)] += 1;
        }

        let mut cum = 0usize;
        let mut b_p50 = 0usize;
        let mut b_p75 = 0usize;
        let mut cvar_bin_sum: u64 = 0;
        let mut busy_cnt: u32 = 0;
        let mut jam_cnt: u32 = 0;

        for (b, &cnt_u32) in hist.iter().enumerate() {
            if cnt_u32 == 0 {
                continue;
            }
            let cnt = cnt_u32 as usize;
            let prev = cum;
            cum += cnt;

            if prev <= idx_p50 && idx_p50 < cum {
                b_p50 = b;
            }
            if prev <= idx_p75 && idx_p75 < cum {
                b_p75 = b;
            }
            let ov_start = prev.max(idx_p90_start);
            if cum > ov_start {
                cvar_bin_sum += ((cum - ov_start) as u64) * (b as u64);
            }

            let val = (b as f32) * bin_unit;
            if val >= t_busy {
                busy_cnt += cnt_u32;
            }
            if val >= t_jam {
                jam_cnt += cnt_u32;
            }
        }

        let p50 = (b_p50 as f32) * bin_unit;
        let p75 = ((b_p75 as f32) * bin_unit).max(p50);
        let p90 = (((cvar_bin_sum as f32) / top_cnt) * bin_unit).max(p75);
        let pb = (busy_cnt as f32 * inv_n).clamp(0.0, 1.0);
        let pj = (jam_cnt as f32 * inv_n).clamp(0.0, pb);
        let jam_pct = (pj * 100.0).round().clamp(0.0, 100.0) as u8;

        summary.p50_stays[cell_c] = p50;
        summary.p75_stays[cell_c] = p75;
        summary.p90_stays[cell_c] = p90;
        summary.p_busy[cell_c] = pb;
        summary.p_jam[cell_c] = pj;

        summary.scenarios[0].step_cost_x4[cell_c] = road_cost(p50);
        summary.scenarios[1].step_cost_x4[cell_c] = road_cost(p75);
        summary.scenarios[2].step_cost_x4[cell_c] = road_cost(p90);
        summary.scenarios[0].p_jam_pct[cell_c] = jam_pct;
        summary.scenarios[1].p_jam_pct[cell_c] = jam_pct;
        summary.scenarios[2].p_jam_pct[cell_c] = jam_pct;
    }
}

// ======================= AVX2 256-SCENARIO CPU FALLBACK =======================

#[derive(Clone, Copy)]
struct CpuCellTrans {
    neigh: [u16; 6],
    cdf: [u16; 6],
    deg: u8,
    step_cost: u8,
    road_idx_plus1: u16,
}

impl Default for CpuCellTrans {
    fn default() -> Self {
        Self {
            neigh: [0; 6],
            cdf: [u16::MAX; 6],
            deg: 0,
            step_cost: 0,
            road_idx_plus1: 0,
        }
    }
}

const CPU_LANE_STRIDE: usize = MAX_CELLS + 16;

struct CpuMcWorkspace {
    trans: [CpuCellTrans; MAX_CELLS],
    lane_acc: [[u16; CPU_LANE_STRIDE]; 8],
    out_stays: Vec<u16>,
}

impl CpuMcWorkspace {
    fn new() -> Self {
        Self {
            trans: [CpuCellTrans::default(); MAX_CELLS],
            lane_acc: [[0u16; CPU_LANE_STRIDE]; 8],
            out_stays: vec![0u16; MAX_CELLS * CPU_SCENARIOS],
        }
    }
}

std::thread_local! {
    static CPU_MC_WS: std::cell::RefCell<Box<CpuMcWorkspace>> =
        std::cell::RefCell::new(Box::new(CpuMcWorkspace::new()));
}

fn fill_cpu_trans_table(
    table: &mut [CpuCellTrans; MAX_CELLS],
    grid: &GridInfo,
    cell_attract: &[f32; MAX_CELLS],
    cell_to_road: &[i16; MAX_CELLS],
    num_cells: usize,
) {
    let nc = num_cells.min(MAX_CELLS);
    for u in 0..nc {
        let sc = grid.step_cost[u];
        let road_idx_plus1 = if cell_to_road[u] >= 0 {
            (cell_to_road[u] as u16) + 1
        } else {
            0
        };
        let mut raw_w = [0.0f32; 6];
        let mut raw_nb = [u as u16; 6];
        let mut deg = 0usize;
        let mut w_sum = 0.0f32;

        if sc > 0 {
            for d in 0..6 {
                let nb_i = grid.neigh[u][d];
                if nb_i >= 0 && (nb_i as usize) < nc {
                    let nb = nb_i as usize;
                    let nb_sc = grid.step_cost[nb];
                    if nb_sc > 0 {
                        let w = (cell_attract[nb] / (nb_sc as f32)).max(1.0e-12f32);
                        raw_w[deg] = w;
                        raw_nb[deg] = nb as u16;
                        w_sum += w;
                        deg += 1;
                    }
                }
            }
        }

        let mut cdf = [u16::MAX; 6];
        if deg > 0 && w_sum > 0.0 {
            let last_nb = raw_nb[deg - 1];
            for slot in &mut raw_nb[deg..6] {
                *slot = last_nb;
            }
            let mut acc = 0.0f32;
            let mut prev_c = 0u16;
            for k in 0..(deg - 1) {
                acc += raw_w[k];
                let c = ((acc / w_sum) * 65535.0f32).round().clamp(1.0, 65534.0) as u16;
                let mono = c.max(prev_c);
                cdf[k] = mono;
                prev_c = mono;
            }
        }

        table[u] = CpuCellTrans {
            neigh: raw_nb,
            cdf,
            deg: deg as u8,
            step_cost: sc,
            road_idx_plus1,
        };
    }
}

#[inline(always)]
fn init_lane_seeds(seed_lo: u32, batch_base: usize) -> [u32; 8] {
    let mut seeds = [0u32; 8];
    for (lane, slot) in seeds.iter_mut().enumerate() {
        let gid = (batch_base + lane) as u32;
        let mut r = seed_lo ^ (gid.wrapping_add(1).wrapping_mul(2_654_435_761));
        r ^= r >> 16;
        r = r.wrapping_mul(2_246_822_507);
        r ^= r >> 13;
        *slot = if r == 0 { 1 } else { r };
    }
    seeds
}

#[inline(always)]
fn simulate_agent_lane(
    start_cell: u16,
    lane: usize,
    horiz: i32,
    trans: &[CpuCellTrans; MAX_CELLS],
    batch_rnd: &[[u32; 8]; 64],
    lane_stays: &mut [u16],
) {
    let mut cur = (start_cell as usize) & (MAX_CELLS - 1);
    let mut prev1: u16 = u16::MAX;
    let mut t: i32 = 0;
    let mut step_idx: usize = 0;

    while t < horiz {
        let tr = &trans[cur];
        let sc = tr.step_cost as i32;
        if sc <= 0 {
            break;
        }
        if tr.deg == 0 {
            if tr.road_idx_plus1 != 0 {
                let r_cur = (tr.road_idx_plus1 - 1) as usize;
                lane_stays[r_cur] = lane_stays[r_cur].saturating_add((horiz - t) as u16);
            }
            break;
        }

        let rnd = batch_rnd[step_idx & 63][lane & 7];
        step_idx += 1;

        let r0 = (rnd & 0xFFFF) as u16;
        let idx0 = usize::from(r0 > tr.cdf[0])
            + usize::from(r0 > tr.cdf[1])
            + usize::from(r0 > tr.cdf[2])
            + usize::from(r0 > tr.cdf[3])
            + usize::from(r0 > tr.cdf[4]);
        let mut chosen = tr.neigh[idx0];
        if chosen == prev1 {
            let r1 = (rnd >> 16) as u16;
            let idx1 = usize::from(r1 > tr.cdf[0])
                + usize::from(r1 > tr.cdf[1])
                + usize::from(r1 > tr.cdf[2])
                + usize::from(r1 > tr.cdf[3])
                + usize::from(r1 > tr.cdf[4]);
            chosen = tr.neigh[idx1];
        }

        if t + sc <= horiz {
            if sc > 1 && tr.road_idx_plus1 != 0 {
                let r_cur = (tr.road_idx_plus1 - 1) as usize;
                lane_stays[r_cur] = lane_stays[r_cur].saturating_add((sc - 1) as u16);
            }
            let chosen_u = (chosen as usize) & (MAX_CELLS - 1);
            let r_nxt_p1 = trans[chosen_u].road_idx_plus1;
            if r_nxt_p1 != 0 {
                let r_nxt = (r_nxt_p1 - 1) as usize;
                lane_stays[r_nxt] = lane_stays[r_nxt].saturating_add(1);
            }
            t += sc;
            prev1 = cur as u16;
            cur = chosen_u;
        } else {
            if tr.road_idx_plus1 != 0 {
                let r_cur = (tr.road_idx_plus1 - 1) as usize;
                lane_stays[r_cur] = lane_stays[r_cur].saturating_add((horiz - t) as u16);
            }
            break;
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn run_crowd_mc_cpu_256_avx2(
    ws: &mut CpuMcWorkspace,
    spawn_cells: &[i32],
    horiz: i32,
    num_cells: usize,
    num_roads: usize,
    seed_lo: u32,
) {
    use core::arch::x86_64::{
        _mm256_loadu_si256, _mm256_slli_epi32, _mm256_srli_epi32, _mm256_storeu_si256,
        _mm256_xor_si256, __m256i,
    };

    let mut batch_rnd = [[0u32; 8]; 64];
    let max_draws = (horiz.clamp(1, 64)) as usize;

    for batch in 0..32usize {
        let init_seeds = init_lane_seeds(seed_lo, batch * 8);
        let mut rng_vec: __m256i = _mm256_loadu_si256(init_seeds.as_ptr() as *const __m256i);

        for lane in 0..8 {
            ws.lane_acc[lane][..num_roads].fill(0);
        }

        for &sp in spawn_cells {
            if sp < 0 || (sp as usize) >= num_cells {
                continue;
            }
            for row in batch_rnd.iter_mut().take(max_draws) {
                rng_vec = _mm256_xor_si256(rng_vec, _mm256_slli_epi32(rng_vec, 13));
                rng_vec = _mm256_xor_si256(rng_vec, _mm256_srli_epi32(rng_vec, 17));
                rng_vec = _mm256_xor_si256(rng_vec, _mm256_slli_epi32(rng_vec, 5));
                _mm256_storeu_si256(row.as_mut_ptr() as *mut __m256i, rng_vec);
            }

            let start_u16 = sp as u16;
            for lane in 0..8 {
                simulate_agent_lane(
                    start_u16,
                    lane,
                    horiz,
                    &ws.trans,
                    &batch_rnd,
                    &mut ws.lane_acc[lane][..num_roads],
                );
            }
        }

        let b_off = batch * 8;
        for r in 0..num_roads {
            let dst_base = r * CPU_SCENARIOS + b_off;
            ws.out_stays[dst_base] = ws.lane_acc[0][r];
            ws.out_stays[dst_base + 1] = ws.lane_acc[1][r];
            ws.out_stays[dst_base + 2] = ws.lane_acc[2][r];
            ws.out_stays[dst_base + 3] = ws.lane_acc[3][r];
            ws.out_stays[dst_base + 4] = ws.lane_acc[4][r];
            ws.out_stays[dst_base + 5] = ws.lane_acc[5][r];
            ws.out_stays[dst_base + 6] = ws.lane_acc[6][r];
            ws.out_stays[dst_base + 7] = ws.lane_acc[7][r];
        }
    }
}

fn run_crowd_mc_cpu_256_scalar(
    ws: &mut CpuMcWorkspace,
    spawn_cells: &[i32],
    horiz: i32,
    num_cells: usize,
    num_roads: usize,
    seed_lo: u32,
) {
    let mut batch_rnd = [[0u32; 8]; 64];
    let max_draws = (horiz.clamp(1, 64)) as usize;

    for batch in 0..32usize {
        let mut rng_lanes = init_lane_seeds(seed_lo, batch * 8);
        for lane in 0..8 {
            ws.lane_acc[lane][..num_roads].fill(0);
        }
        for &sp in spawn_cells {
            if sp < 0 || (sp as usize) >= num_cells {
                continue;
            }
            for row in batch_rnd.iter_mut().take(max_draws) {
                for l in 0..8 {
                    let mut r = rng_lanes[l];
                    r ^= r << 13;
                    r ^= r >> 17;
                    r ^= r << 5;
                    rng_lanes[l] = r;
                    row[l] = r;
                }
            }
            let start_u16 = sp as u16;
            for lane in 0..8 {
                simulate_agent_lane(
                    start_u16,
                    lane,
                    horiz,
                    &ws.trans,
                    &batch_rnd,
                    &mut ws.lane_acc[lane][..num_roads],
                );
            }
        }
        let b_off = batch * 8;
        for r in 0..num_roads {
            let dst_base = r * CPU_SCENARIOS + b_off;
            for lane in 0..8 {
                ws.out_stays[dst_base + lane] = ws.lane_acc[lane][r];
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_crowd_mc_cpu_256(
    cfg: &MatchConfig,
    grid: &GridInfo,
    cell_attract: &[f32; MAX_CELLS],
    cell_to_road: &[i16; MAX_CELLS],
    road_cells: &[usize],
    parsed_others: &[OpponentTeamObs],
    m_eff: f32,
    day_steps: i32,
    seed_lo: u32,
    t0: Instant,
) -> Box<CrowdMcSummary> {
    let mut summary = CrowdMcSummary::new_boxed(McBackendUsed::Avx2Cpu, CPU_SCENARIOS, grid, cfg);
    let num_roads = road_cells.len();
    let horiz = day_steps.min(CPU_MAX_HORIZ);
    if num_roads == 0 || horiz <= 0 || m_eff <= 0.0 {
        summary.elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        return summary;
    }

    let (spawns, simulated_teams) =
        build_spawn_plan(cfg, grid, parsed_others, m_eff, MAX_SPAWNS_CPU, seed_lo);
    if spawns.is_empty() {
        summary.elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        return summary;
    }

    let num_cells = cfg.num_cells.min(MAX_CELLS);
    CPU_MC_WS.with(|cell| {
        let mut ws = cell.borrow_mut();
        fill_cpu_trans_table(&mut ws.trans, grid, cell_attract, cell_to_road, num_cells);

        let mut used_avx2 = false;
        #[cfg(target_arch = "x86_64")]
        {
            if std::is_x86_feature_detected!("avx2") {
                // SAFETY: runtime feature check confirmed AVX2 support on this x86_64 CPU.
                unsafe {
                    run_crowd_mc_cpu_256_avx2(
                        &mut ws,
                        &spawns,
                        horiz,
                        num_cells,
                        num_roads,
                        seed_lo,
                    );
                }
                used_avx2 = true;
            }
        }
        if !used_avx2 {
            run_crowd_mc_cpu_256_scalar(&mut ws, &spawns, horiz, num_cells, num_roads, seed_lo);
        }

        reduce_road_stays_histogram(
            cfg,
            road_cells,
            &ws.out_stays[..num_roads * CPU_SCENARIOS],
            CPU_SCENARIOS,
            m_eff,
            simulated_teams,
            day_steps,
            horiz,
            &mut summary,
        );
    });

    summary.elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    summary
}

// ======================= PUBLIC ENTRYPOINT =======================

pub fn run_crowd_monte_carlo(
    cfg: &MatchConfig,
    grid: &GridInfo,
    parsed_others: &[OpponentTeamObs],
    m_eff: f32,
    day_steps: i32,
    seed: u64,
    force_cpu: bool,
    timeout_ms: f64,
) -> Box<CrowdMcSummary> {
    let t_start = Instant::now();
    let num_cells = cfg.num_cells.min(MAX_CELLS);
    let mut cell_to_road = [-1i16; MAX_CELLS];
    let mut road_cells: Vec<usize> = Vec::with_capacity(num_cells);
    for c in 0..num_cells {
        if cfg.is_road.get(c).copied().unwrap_or(0) != 0 {
            cell_to_road[c] = road_cells.len() as i16;
            road_cells.push(c);
        }
    }

    let seed_lo = mix_seed_lo(seed);
    let cell_attract = compute_cell_attraction(cfg, grid);

    if !force_cpu && timeout_ms > 0.0 {
        if let Some(runner_mtx) = get_opencl_runner() {
            let t0 = Instant::now();
            if road_cells.is_empty() || day_steps <= 0 || m_eff <= 0.0 {
                let mut s = CrowdMcSummary::new_boxed(
                    McBackendUsed::OpenClGpu,
                    GPU_SCENARIOS,
                    grid,
                    cfg,
                );
                s.elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
                return s;
            }

            let horiz = day_steps.min(GPU_MAX_HORIZ);
            let (spawns, simulated_teams) =
                build_spawn_plan(cfg, grid, parsed_others, m_eff, MAX_SPAWNS_GPU, seed_lo);
            if spawns.is_empty() {
                let mut s = CrowdMcSummary::new_boxed(
                    McBackendUsed::OpenClGpu,
                    GPU_SCENARIOS,
                    grid,
                    cfg,
                );
                s.elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
                return s;
            }

            let mut guard = runner_mtx.lock().unwrap_or_else(|e| e.into_inner());
            if t0.elapsed().as_secs_f64() * 1000.0 < timeout_ms {
                let num_roads = road_cells.len();
                let ok = guard.dispatch(
                    grid,
                    &cell_attract,
                    &spawns,
                    &cell_to_road,
                    num_roads,
                    horiz,
                    num_cells,
                    seed_lo,
                );
                if ok {
                    let mut summary = CrowdMcSummary::new_boxed(
                        McBackendUsed::OpenClGpu,
                        GPU_SCENARIOS,
                        grid,
                        cfg,
                    );
                    reduce_road_stays_histogram(
                        cfg,
                        &road_cells,
                        &guard.readback_stays[..num_roads * GPU_SCENARIOS],
                        GPU_SCENARIOS,
                        m_eff,
                        simulated_teams,
                        day_steps,
                        horiz,
                        &mut summary,
                    );
                    drop(guard);
                    summary.elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
                    return summary;
                }
            }
        }
    }

    run_crowd_mc_cpu_256(
        cfg,
        grid,
        &cell_attract,
        &cell_to_road,
        &road_cells,
        parsed_others,
        m_eff,
        day_steps,
        seed_lo,
        t_start,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::{BitMask256, GridInfo};
    use crate::json::parse_json;
    use crate::repr::DayRepresentation;
    use crate::wire::{parse_match_config, OpponentAgentObs};

    #[test]
    fn test_crowd_mc_cpu_and_gpu_quantiles_monotonic_on_mock_q11() {
        let mock_s = std::fs::read_to_string(
            crate::wire::test_repo_root().join("official/vn/maps/mock_contest_maps.json"),
        )
        .unwrap();
        let mock_j = parse_json(&mock_s).unwrap();
        let q11 = mock_j
            .get("maps")
            .unwrap()
            .as_arr()
            .unwrap()
            .iter()
            .find(|m| m.get("name").and_then(|v| v.as_str()) == Some("Q11"))
            .unwrap();
        let cfg = parse_match_config(q11.get("config").unwrap()).unwrap();
        let rs = vec![0i32; cfg.num_cells];
        let g = GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &rs);

        // 1. Forced AVX2 CPU 256-scenario path (warm thread-local workspace once, then measure steady-state)
        let _warm_cpu = run_crowd_monte_carlo(&cfg, &g, &[], 16.0, cfg.day_steps[0], 2025, true, 25.0);
        let cpu_mc = run_crowd_monte_carlo(&cfg, &g, &[], 16.0, cfg.day_steps[0], 2026, true, 25.0);
        assert_eq!(cpu_mc.backend, McBackendUsed::Avx2Cpu);
        assert_eq!(cpu_mc.num_scenarios, 256);

        let mut road_cnt = 0usize;
        let mut nonzero_roads = 0usize;
        for c in 0..cfg.num_cells {
            if cfg.is_road[c] != 0 {
                road_cnt += 1;
                if cpu_mc.p90_stays[c] > 0.0 {
                    nonzero_roads += 1;
                }
                assert!(cpu_mc.p50_stays[c] <= cpu_mc.p75_stays[c] + 1e-4);
                assert!(cpu_mc.p75_stays[c] <= cpu_mc.p90_stays[c] + 1e-4);
                assert!(cpu_mc.scenarios[0].step_cost_x4[c] <= cpu_mc.scenarios[2].step_cost_x4[c]);
            }
        }
        assert!(road_cnt > 0);
        assert!(nonzero_roads > 0, "CPU MC must produce positive road stays on Q11");

        // 2. Auto path (uses OpenCL RTX 4060 if available on PC 1, else clean Avx2Cpu fallback)
        // Warm once for one-time OpenCL kernel compilation, then time steady-state dispatch:
        let _warm = run_crowd_monte_carlo(&cfg, &g, &[], 16.0, cfg.day_steps[0], 2026, false, 50.0);
        let auto_mc = run_crowd_monte_carlo(&cfg, &g, &[], 16.0, cfg.day_steps[0], 2027, false, 20.0);
        if opencl_gpu_available() {
            assert_eq!(auto_mc.backend, McBackendUsed::OpenClGpu);
            assert_eq!(auto_mc.num_scenarios, 2048);
        }
        let mut gpu_nonzero = 0usize;
        for c in 0..cfg.num_cells {
            if cfg.is_road[c] != 0 {
                if auto_mc.p90_stays[c] > 0.0 {
                    gpu_nonzero += 1;
                }
                assert!(auto_mc.p50_stays[c] <= auto_mc.p75_stays[c] + 1e-4);
                assert!(auto_mc.p75_stays[c] <= auto_mc.p90_stays[c] + 1e-4);
                assert!(auto_mc.scenarios[0].step_cost_x4[c] <= auto_mc.scenarios[2].step_cost_x4[c]);
            }
        }
        assert!(gpu_nonzero > 0, "Auto/GPU MC must produce positive road stays on Q11");
        println!(
            "[Q11 CrowdMC] opencl_available={} device={:?} auto_backend={:?} auto_ms={:.3} cpu_ms={:.3}",
            opencl_gpu_available(),
            opencl_gpu_device_name(),
            auto_mc.backend,
            auto_mc.elapsed_ms,
            cpu_mc.elapsed_ms
        );
    }

    #[test]
    fn test_apply_mc_summary_updates_crowd_flow_field_and_players_thresholds() {
        let src = r#"{
          "map": {
            "width": 5,
            "height": 2,
            "cells": [
              [0, 1, 1, 1, 0],
              [0, 0, 0, 0, 0]
            ]
          },
          "spots": [
            {"id": 0, "x": 4, "y": 0, "brand": 0, "stocks": 5}
          ],
          "agents": [0],
          "daySteps": [90, 120],
          "fuelLimits": 80,
          "busyThreshold": 2.0,
          "jammedThreshold": 4.0,
          "players": 20
        }"#;
        let cfg = parse_match_config(&parse_json(src).unwrap()).unwrap();
        let rs = vec![0i32; cfg.num_cells];
        let g = GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &rs);

        let mut repr = DayRepresentation::build(
            &cfg,
            &rs,
            None,
            &cfg.spot_stock,
            &BitMask256::default(),
            &[0],
            &cfg.agent_starts,
            1,
            None,
        );

        let mut mc = run_crowd_monte_carlo(&cfg, &g, &[], 18.0, 90, 42, true, 25.0);
        // Server thresholds: t_busy = 2.0 * 20 = 40.0, t_jam = 4.0 * 20 = 80.0
        mc.p50_stays[1] = 20.0; // smooth (< 40)
        mc.p75_stays[1] = 50.0; // busy (>= 40, < 80)
        mc.p90_stays[1] = 95.0; // jammed (>= 80)
        mc.p_busy[1] = 0.40;
        mc.p_jam[1] = 0.22;

        mc.p50_stays[2] = 85.0;
        mc.p75_stays[2] = 90.0;
        mc.p90_stays[2] = 110.0;
        mc.p_busy[2] = 0.90;
        mc.p_jam[2] = 0.75;

        mc.p50_stays[3] = 5.0;
        mc.p75_stays[3] = 10.0;
        mc.p90_stays[3] = 15.0;
        mc.p_busy[3] = 0.0;
        mc.p_jam[3] = 0.0;

        repr.crowd.eve_of_bottleneck_true = false;
        repr.crowd.apply_mc_summary(&cfg, &mc);

        assert_eq!(repr.crowd.scenarios[0].step_cost_x4[1], 1);
        assert_eq!(repr.crowd.scenarios[1].step_cost_x4[1], 2);
        assert_eq!(repr.crowd.scenarios[2].step_cost_x4[1], 4);
        assert_eq!(repr.crowd.scenarios[0].p_jam_pct[1], 22);
        assert_eq!(repr.crowd.scenarios[0].step_cost_x4[2], 4);
        assert_eq!(repr.crowd.scenarios[0].p_jam_pct[2], 75);
        assert_eq!(repr.crowd.scenarios[2].step_cost_x4[3], 1);
        assert!((repr.crowd.p_jam_next[2] - 0.75).abs() < 1e-6);
        assert!(repr.crowd.marginal_road_risk[2] > repr.crowd.marginal_road_risk[1]);
        assert!(repr.crowd.marginal_road_risk[1] > repr.crowd.marginal_road_risk[3]);
        assert!(repr.crowd.eve_of_bottleneck_true);
    }

    #[test]
    fn test_crowd_mc_edge_cases_and_multithread_safety() {
        // 1. Map with zero roads and day_steps == 0
        let src = r#"{
          "map": {
            "width": 4,
            "height": 3,
            "cells": [
              [0, 0, 2, 0],
              [0, 3, 0, 0],
              [0, 0, 0, 0]
            ]
          },
          "spots": [{"id": 0, "x": 3, "y": 2, "brand": 0, "stocks": 3}],
          "agents": [0, 8],
          "daySteps": [0, 40],
          "fuelLimits": 50,
          "busyThreshold": 2.0,
          "jammedThreshold": 4.0,
          "players": 10
        }"#;
        let cfg = parse_match_config(&parse_json(src).unwrap()).unwrap();
        let rs = vec![0i32; cfg.num_cells];
        let g = GridInfo::new(cfg.width, cfg.height, &cfg.terrain, &rs);

        let zero_ds = run_crowd_monte_carlo(&cfg, &g, &[], 10.0, 0, 99, false, 20.0);
        for c in 0..cfg.num_cells {
            assert_eq!(zero_ds.p90_stays[c], 0.0);
            assert_eq!(zero_ds.scenarios[0].step_cost_x4[c], g.step_cost[c]);
        }

        let no_roads = run_crowd_monte_carlo(&cfg, &g, &[], 10.0, 40, 100, false, 20.0);
        for c in 0..cfg.num_cells {
            assert_eq!(no_roads.p90_stays[c], 0.0);
            assert_eq!(no_roads.scenarios[0].step_cost_x4[c], g.step_cost[c]);
        }

        // Zero timeout falls back cleanly to Avx2Cpu
        let zero_to = run_crowd_monte_carlo(&cfg, &g, &[], 10.0, 40, 101, false, 0.0);
        assert_eq!(zero_to.backend, McBackendUsed::Avx2Cpu);

        // 2. Concurrent multi-threaded OpenCL / CPU calls with observed opponents
        let mock_s = std::fs::read_to_string(
            crate::wire::test_repo_root().join("official/vn/maps/mock_contest_maps.json"),
        )
        .unwrap();
        let mock_j = parse_json(&mock_s).unwrap();
        let q11 = mock_j
            .get("maps")
            .unwrap()
            .as_arr()
            .unwrap()
            .iter()
            .find(|m| m.get("name").and_then(|v| v.as_str()) == Some("Q11"))
            .unwrap();
        let q_cfg = std::sync::Arc::new(parse_match_config(q11.get("config").unwrap()).unwrap());
        let q_rs = vec![0i32; q_cfg.num_cells];
        let q_grid = std::sync::Arc::new(GridInfo::new(
            q_cfg.width,
            q_cfg.height,
            &q_cfg.terrain,
            &q_rs,
        ));
        let obs = std::sync::Arc::new(vec![
            OpponentTeamObs {
                team_id: 2,
                agents: q_cfg
                    .agent_starts
                    .iter()
                    .map(|&p| OpponentAgentObs {
                        pos: p,
                        fuel: q_cfg.fuel_limit,
                        kind: Some(0),
                    })
                    .collect(),
            },
            OpponentTeamObs {
                team_id: 3,
                agents: q_cfg
                    .agent_starts
                    .iter()
                    .map(|&p| OpponentAgentObs {
                        pos: p,
                        fuel: q_cfg.fuel_limit,
                        kind: Some(0),
                    })
                    .collect(),
            },
        ]);

        let mut handles = Vec::new();
        for tid in 0..4u64 {
            let c_cfg = std::sync::Arc::clone(&q_cfg);
            let c_g = std::sync::Arc::clone(&q_grid);
            let c_obs = std::sync::Arc::clone(&obs);
            handles.push(std::thread::spawn(move || {
                let mc = run_crowd_monte_carlo(
                    &c_cfg,
                    &c_g,
                    &c_obs,
                    14.0,
                    c_cfg.day_steps[0],
                    5000 + tid,
                    tid % 2 == 1,
                    30.0,
                );
                for c in 0..c_cfg.num_cells {
                    if c_cfg.is_road[c] != 0 {
                        assert!(mc.p50_stays[c] <= mc.p75_stays[c] + 1e-4);
                        assert!(mc.p75_stays[c] <= mc.p90_stays[c] + 1e-4);
                    }
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
    }
}
