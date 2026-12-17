//! Same-device independent DX12 3D skinned companion renderer (`6a.5` pass between Ring & AVFX).
//!
//! - Zero extra D3D12 hooks (shares `ring_pass` open command list, RTV, scene Reverse-Z depth SRV,
//!   and GPU timestamp query).
//! - Self-owned `D32_FLOAT` Reverse-Z self-depth buffer (`GREATER_EQUAL`, `DepthWriteMask = ALL`),
//!   created inside `d3d12_hooks::with_internal_dsv_guard` so game depth tracking is untouched.
//! - Static per-model GPU buffers (VB, IB, `_d/_n/_s/_id` Texture2Ds with mipmaps) uploaded ONCE
//!   per `CompanionModel` with 8-frame deferred staging retirement (ZERO per-frame texture uploads).

use std::ffi::c_void;
use std::mem::{self, offset_of, ManuallyDrop};
use std::ptr;
use std::slice;
use std::sync::Arc;

use glam::{Mat4, Vec3};
use parking_lot::Mutex;
use windows::core::{s, Interface, PCSTR};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{ID3DBlob, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::companion::CompanionModel;
use crate::d3d12_hooks::{self, ResourceBarrierFn};
use crate::logging;

use super::mtrl::DecodedCompanionTex;
use super::{CompanionModelBundle, SkinnedModel, MAX_COMPANION_BONES};

const NUM_RING_SLOTS: usize = 3;
const GPU_RETIRE_FRAME_LAG: u64 = 8;
const MODEL_COUNT: usize = 6;
const MAX_DRAWS: usize = 2; // companion plus one attached weapon or temporary animation prop
const MAX_SUBMESH_CB_DRAWS: usize = 6; // accommodates multi-material models + attached weapon
// Slot 0 = scene depth; Eos(4) + Selene(4) + Seraph(4) + Fray(8, 2 mats) + FrayWeapon(4) + WingProp(4) = 29
const COMPANION_SRV_SLOTS: u32 = 29;
const SHADER_SRC: &str = include_str!("shader.hlsl");

#[repr(C)]
#[derive(Clone, Copy)]
struct GpuCompanionVertex {
    pos: [f32; 3],
    normal: [f32; 3],
    tangent: [f32; 4],
    color: [f32; 4],
    uv: [f32; 2],
    bone_indices: [u32; 4],
    bone_weights: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CompanionCB {
    view_proj: [[f32; 4]; 4],
    skin_world: [[[f32; 4]; 4]; MAX_COMPANION_BONES],
    camera_pos_occ: [f32; 4],
    screen_params: [f32; 4],
    shade_params: [f32; 4],
    cs_diffuse: [[f32; 4]; 32],
    cs_specular: [[f32; 4]; 32],
    cs_emissive: [[f32; 4]; 32],
}

#[derive(Clone)]
pub struct SkinnedDraw {
    pub bundle: Arc<CompanionModelBundle>,
    pub skin_world_mats: [Mat4; MAX_COMPANION_BONES],
    pub alpha: f32,
}

#[derive(Clone)]
pub struct CompanionFrameSubmission {
    pub draws: [Option<SkinnedDraw>; MAX_DRAWS],
    pub depth_occlusion: bool,
    pub view_proj: Mat4,
    pub camera_pos: Vec3,
    pub depth_bias: f32,
    pub frame_index: u64,
}

impl Default for CompanionFrameSubmission {
    fn default() -> Self {
        Self {
            draws: [None, None],
            depth_occlusion: true,
            view_proj: Mat4::IDENTITY,
            camera_pos: Vec3::ZERO,
            depth_bias: 0.0002,
            frame_index: 0,
        }
    }
}

struct PendingCompanionSlot {
    sub: CompanionFrameSubmission,
    dirty: bool,
}

static PENDING_FRAME: Mutex<PendingCompanionSlot> = Mutex::new(PendingCompanionSlot {
    sub: CompanionFrameSubmission {
        draws: [None, None],
        depth_occlusion: true,
        view_proj: Mat4::IDENTITY,
        camera_pos: Vec3::ZERO,
        depth_bias: 0.0002,
        frame_index: 0,
    },
    dirty: false,
});

pub fn set_frame_submission(sub: CompanionFrameSubmission) {
    let mut g = PENDING_FRAME.lock();
    g.sub = sub;
    g.dirty = true;
}

pub fn has_pending_work() -> bool {
    let g = PENDING_FRAME.lock();
    g.sub.draws.iter().any(Option::is_some)
}

struct GpuCompanionSubmesh {
    vb: ID3D12Resource,
    ib: ID3D12Resource,
    vertex_count: u32,
    index_count: u32,
    _textures: [ID3D12Resource; 4],
    base_srv_slot: u32,
    cs_diffuse: [[f32; 4]; 32],
    cs_specular: [[f32; 4]; 32],
    cs_emissive: [[f32; 4]; 32],
    alpha_threshold: f32,
    shade_params: [f32; 4],
}

struct GpuCompanionModel {
    submeshes: Vec<GpuCompanionSubmesh>,
}

struct GpuCompanionRenderer {
    device_raw: usize,
    rtv_format: DXGI_FORMAT,
    srv_heap: ID3D12DescriptorHeap,
    srv_inc_size: u32,
    dsv_heap: ID3D12DescriptorHeap,
    self_depth: Option<(ID3D12Resource, u32, u32)>,
    root_sig: ID3D12RootSignature,
    pso: ID3D12PipelineState,
    pso_depth_prepass: ID3D12PipelineState,
    pso_alpha: ID3D12PipelineState,
    cb_slots: [ID3D12Resource; NUM_RING_SLOTS],
    cb_ptrs: [*mut u8; NUM_RING_SLOTS],
    models: [Option<GpuCompanionModel>; MODEL_COUNT],
    retiring: Vec<(u64, ID3D12Resource)>,
    bound_depth_raw: usize,
    bound_depth_fmt: DXGI_FORMAT,
    cached_sub: CompanionFrameSubmission,
    first_draw_logged: bool,
}

unsafe impl Send for GpuCompanionRenderer {}

static COMPANION_RENDERER: Mutex<Option<GpuCompanionRenderer>> = Mutex::new(None);

pub fn reset_renderer() {
    *COMPANION_RENDERER.lock() = None;
}

#[inline]
fn model_slot_index(model: SkinnedModel) -> usize {
    match model {
        SkinnedModel::Companion(CompanionModel::Eos) => 0,
        SkinnedModel::Companion(CompanionModel::Selene) => 1,
        SkinnedModel::Companion(CompanionModel::Seraph) => 2,
        SkinnedModel::Companion(CompanionModel::Fray) => 3,
        SkinnedModel::FrayWeapon => 4,
        SkinnedModel::WingProp => 5,
    }
}

#[inline]
fn model_base_srv_slot(model: SkinnedModel) -> u32 {
    match model {
        SkinnedModel::Companion(CompanionModel::Eos) => 1,
        SkinnedModel::Companion(CompanionModel::Selene) => 5,
        SkinnedModel::Companion(CompanionModel::Seraph) => 9,
        SkinnedModel::Companion(CompanionModel::Fray) => 13,
        SkinnedModel::FrayWeapon => 21,
        SkinnedModel::WingProp => 25,
    }
}

#[inline]
fn model_max_submesh_slots(model: SkinnedModel) -> usize {
    match model {
        SkinnedModel::Companion(CompanionModel::Fray) => 2,
        _ => 1,
    }
}

#[inline]
fn align_up(v: usize, align: usize) -> usize {
    (v + align - 1) & !(align - 1)
}

#[cfg(test)]
pub(crate) fn verify_shader_compiles_without_warnings() -> Result<(), String> {
    for (entry, target) in [(s!("vs_main"), s!("vs_5_0")), (s!("ps_main"), s!("ps_5_0"))] {
        let mut blob: Option<ID3DBlob> = None;
        let mut err: Option<ID3DBlob> = None;
        let hr = unsafe {
            D3DCompile(
                SHADER_SRC.as_ptr() as *const c_void,
                SHADER_SRC.len(),
                None,
                None,
                None,
                entry,
                target,
                1 << 15,
                0,
                &mut blob,
                Some(&mut err),
            )
        };
        let msg = err
            .map(|e| unsafe {
                let s = slice::from_raw_parts(e.GetBufferPointer() as *const u8, e.GetBufferSize());
                String::from_utf8_lossy(s).trim().to_owned()
            })
            .unwrap_or_default();
        if hr.is_err() || blob.is_none() {
            return Err(format!("Companion HLSL compile failed: {msg} ({hr:?})"));
        }
        if !msg.is_empty() {
            return Err(format!("Companion HLSL compile warning: {msg}"));
        }
    }
    Ok(())
}

unsafe fn compile_hlsl(src: &str, entry: PCSTR, target: PCSTR) -> Result<ID3DBlob, String> {
    let mut blob: Option<ID3DBlob> = None;
    let mut err: Option<ID3DBlob> = None;
    let hr = D3DCompile(
        src.as_ptr() as *const c_void,
        src.len(),
        None,
        None,
        None,
        entry,
        target,
        1 << 15, // D3DCOMPILE_OPTIMIZATION_LEVEL3
        0,
        &mut blob,
        Some(&mut err),
    );
    if hr.is_err() {
        let msg = err
            .map(|e| {
                let s = slice::from_raw_parts(e.GetBufferPointer() as *const u8, e.GetBufferSize());
                String::from_utf8_lossy(s).into_owned()
            })
            .unwrap_or_else(|| format!("{hr:?}"));
        return Err(format!("Companion HLSL compile failed: {msg}"));
    }
    blob.ok_or_else(|| "Companion HLSL returned null blob".to_string())
}

unsafe fn create_upload_buffer(device: &ID3D12Device, size: u64) -> Result<ID3D12Resource, String> {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_UPLOAD,
        CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
        MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
        CreationNodeMask: 0,
        VisibleNodeMask: 0,
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Alignment: 0,
        Width: size.max(256),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_NONE,
    };
    let mut res: Option<ID3D12Resource> = None;
    device
        .CreateCommittedResource(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            &desc,
            D3D12_RESOURCE_STATE_GENERIC_READ,
            None,
            &mut res,
        )
        .map_err(|e| format!("Companion CreateCommittedResource(UPLOAD) failed: {e:?}"))?;
    res.ok_or_else(|| "Companion upload resource null".to_string())
}

unsafe fn upload_static_buffer(
    device: &ID3D12Device,
    cmd_list: &ID3D12GraphicsCommandList,
    bytes: &[u8],
    final_state: D3D12_RESOURCE_STATES,
    orig_barrier: ResourceBarrierFn,
) -> Result<(ID3D12Resource, ID3D12Resource), String> {
    let size = (bytes.len() as u64).max(16);
    let staging = create_upload_buffer(device, size)?;
    let mut mapped = ptr::null_mut();
    staging
        .Map(0, None, Some(&mut mapped))
        .map_err(|e| format!("Companion staging Map failed: {e:?}"))?;
    ptr::copy_nonoverlapping(bytes.as_ptr(), mapped as *mut u8, bytes.len());
    staging.Unmap(0, None);

    let default_heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
        MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
        CreationNodeMask: 0,
        VisibleNodeMask: 0,
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Alignment: 0,
        Width: size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_NONE,
    };
    let mut gpu_buf: Option<ID3D12Resource> = None;
    device
        .CreateCommittedResource(
            &default_heap,
            D3D12_HEAP_FLAG_NONE,
            &desc,
            D3D12_RESOURCE_STATE_COPY_DEST,
            None,
            &mut gpu_buf,
        )
        .map_err(|e| format!("Companion CreateCommittedResource(DEFAULT buf) failed: {e:?}"))?;
    let gpu_buf = gpu_buf.ok_or("Companion default buffer null")?;

    cmd_list.CopyBufferRegion(&gpu_buf, 0, &staging, 0, bytes.len() as u64);
    let barrier = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: ManuallyDrop::new(Some(gpu_buf.clone())),
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: D3D12_RESOURCE_STATE_COPY_DEST,
                StateAfter: final_state,
            }),
        },
    };
    orig_barrier(cmd_list.as_raw(), 1, &barrier);
    let t = ManuallyDrop::into_inner(barrier.Anonymous.Transition);
    let _ = ManuallyDrop::into_inner(t.pResource);
    Ok((gpu_buf, staging))
}

unsafe fn upload_static_texture(
    device: &ID3D12Device,
    cmd_list: &ID3D12GraphicsCommandList,
    srv_heap: &ID3D12DescriptorHeap,
    srv_slot: u32,
    inc_size: u32,
    tex: &DecodedCompanionTex,
    orig_barrier: ResourceBarrierFn,
) -> Result<(ID3D12Resource, ID3D12Resource), String> {
    let mip_count = tex.mips.len().clamp(1, 16) as u16;
    let tex_desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Alignment: 0,
        Width: tex.width as u64,
        Height: tex.height,
        DepthOrArraySize: 1,
        MipLevels: mip_count,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: D3D12_RESOURCE_FLAG_NONE,
    };
    let default_heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
        MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
        CreationNodeMask: 0,
        VisibleNodeMask: 0,
    };
    let mut gpu_tex: Option<ID3D12Resource> = None;
    device
        .CreateCommittedResource(
            &default_heap,
            D3D12_HEAP_FLAG_NONE,
            &tex_desc,
            D3D12_RESOURCE_STATE_COPY_DEST,
            None,
            &mut gpu_tex,
        )
        .map_err(|e| format!("Companion Texture2D alloc failed for {}: {e:?}", tex.path))?;
    let gpu_tex = gpu_tex.ok_or("Companion Texture2D null")?;

    let mut footprints = Vec::with_capacity(mip_count as usize);
    let mut total_bytes = 0usize;
    for &(mw, mh, _) in tex.mips.iter().take(mip_count as usize) {
        total_bytes = align_up(total_bytes, D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT as usize);
        let row_pitch = align_up((mw as usize) * 4, D3D12_TEXTURE_DATA_PITCH_ALIGNMENT as usize);
        footprints.push((total_bytes, row_pitch, mw, mh));
        total_bytes += row_pitch * (mh as usize);
    }

    let staging = create_upload_buffer(device, total_bytes as u64)?;
    let mut mapped = ptr::null_mut();
    staging
        .Map(0, None, Some(&mut mapped))
        .map_err(|e| format!("Companion tex staging Map failed: {e:?}"))?;
    let dst_base = mapped as *mut u8;
    for (mip_idx, &(offset, row_pitch, mw, mh)) in footprints.iter().enumerate() {
        let src = &tex.mips[mip_idx].2;
        let row_bytes = (mw as usize) * 4;
        for row in 0..(mh as usize) {
            ptr::copy_nonoverlapping(
                src.as_ptr().add(row * row_bytes),
                dst_base.add(offset + row * row_pitch),
                row_bytes,
            );
        }
    }
    staging.Unmap(0, None);

    for (mip_idx, &(offset, row_pitch, mw, mh)) in footprints.iter().enumerate() {
        let dst_loc = D3D12_TEXTURE_COPY_LOCATION {
            pResource: ManuallyDrop::new(Some(gpu_tex.clone())),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                SubresourceIndex: mip_idx as u32,
            },
        };
        let src_loc = D3D12_TEXTURE_COPY_LOCATION {
            pResource: ManuallyDrop::new(Some(staging.clone())),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: offset as u64,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                        Width: mw,
                        Height: mh,
                        Depth: 1,
                        RowPitch: row_pitch as u32,
                    },
                },
            },
        };
        cmd_list.CopyTextureRegion(&dst_loc, 0, 0, 0, &src_loc, None);
        let _ = ManuallyDrop::into_inner(dst_loc.pResource);
        let _ = ManuallyDrop::into_inner(src_loc.pResource);
    }

    let barrier = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: ManuallyDrop::new(Some(gpu_tex.clone())),
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: D3D12_RESOURCE_STATE_COPY_DEST,
                StateAfter: D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
            }),
        },
    };
    orig_barrier(cmd_list.as_raw(), 1, &barrier);
    let t = ManuallyDrop::into_inner(barrier.Anonymous.Transition);
    let _ = ManuallyDrop::into_inner(t.pResource);

    let srv_desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV {
                MostDetailedMip: 0,
                MipLevels: mip_count as u32,
                PlaneSlice: 0,
                ResourceMinLODClamp: 0.0,
            },
        },
    };
    let mut cpu_h = srv_heap.GetCPUDescriptorHandleForHeapStart();
    cpu_h.ptr += (srv_slot as usize) * (inc_size as usize);
    device.CreateShaderResourceView(&gpu_tex, Some(&srv_desc), cpu_h);
    Ok((gpu_tex, staging))
}

impl GpuCompanionRenderer {
    unsafe fn new(device: &ID3D12Device, rtv_format: DXGI_FORMAT) -> Result<Self, String> {
        let srv_heap: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: COMPANION_SRV_SLOTS,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
            .map_err(|e| format!("Companion SRV heap failed: {e:?}"))?;
        let srv_inc_size =
            device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);

        let dsv_heap: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_DSV,
                NumDescriptors: 1,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                NodeMask: 0,
            })
            .map_err(|e| format!("Companion DSV heap failed: {e:?}"))?;

        let r_depth = D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: 1,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: D3D12_DESCRIPTOR_RANGE_OFFSET_APPEND,
        };
        let r_mat = D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: 4,
            BaseShaderRegister: 1,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: D3D12_DESCRIPTOR_RANGE_OFFSET_APPEND,
        };
        let root_params = [
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_CBV,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    Descriptor: D3D12_ROOT_DESCRIPTOR {
                        ShaderRegister: 0,
                        RegisterSpace: 0,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                        NumDescriptorRanges: 1,
                        pDescriptorRanges: &r_depth,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
            },
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                        NumDescriptorRanges: 1,
                        pDescriptorRanges: &r_mat,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
            },
        ];
        let static_sampler = D3D12_STATIC_SAMPLER_DESC {
            Filter: D3D12_FILTER_ANISOTROPIC,
            AddressU: D3D12_TEXTURE_ADDRESS_MODE_WRAP,
            AddressV: D3D12_TEXTURE_ADDRESS_MODE_WRAP,
            AddressW: D3D12_TEXTURE_ADDRESS_MODE_WRAP,
            MipLODBias: 0.0,
            MaxAnisotropy: 8,
            ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
            BorderColor: D3D12_STATIC_BORDER_COLOR_TRANSPARENT_BLACK,
            MinLOD: 0.0,
            MaxLOD: f32::MAX,
            ShaderRegister: 0,
            RegisterSpace: 0,
            ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
        };
        let rs_desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: root_params.len() as u32,
            pParameters: root_params.as_ptr(),
            NumStaticSamplers: 1,
            pStaticSamplers: &static_sampler,
            Flags: D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
        };
        let mut rs_blob: Option<ID3DBlob> = None;
        let mut rs_err: Option<ID3DBlob> = None;
        D3D12SerializeRootSignature(
            &rs_desc,
            D3D_ROOT_SIGNATURE_VERSION_1,
            &mut rs_blob,
            Some(&mut rs_err),
        )
        .map_err(|e| format!("Companion SerializeRootSignature failed: {e:?}"))?;
        let rs_blob = rs_blob.ok_or("Companion root signature blob null")?;
        let root_sig: ID3D12RootSignature = device
            .CreateRootSignature(
                0,
                slice::from_raw_parts(
                    rs_blob.GetBufferPointer() as *const u8,
                    rs_blob.GetBufferSize(),
                ),
            )
            .map_err(|e| format!("Companion CreateRootSignature failed: {e:?}"))?;

        let vs_blob = compile_hlsl(SHADER_SRC, s!("vs_main"), s!("vs_5_0"))?;
        let ps_blob = compile_hlsl(SHADER_SRC, s!("ps_main"), s!("ps_5_0"))?;

        let input_layout = [
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: s!("POSITION"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32B32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: offset_of!(GpuCompanionVertex, pos) as u32,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: s!("NORMAL"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32B32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: offset_of!(GpuCompanionVertex, normal) as u32,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: s!("TANGENT"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: offset_of!(GpuCompanionVertex, tangent) as u32,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: s!("COLOR"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: offset_of!(GpuCompanionVertex, color) as u32,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: s!("TEXCOORD"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: offset_of!(GpuCompanionVertex, uv) as u32,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: s!("BLENDINDICES"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32B32A32_UINT,
                InputSlot: 0,
                AlignedByteOffset: offset_of!(GpuCompanionVertex, bone_indices) as u32,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: s!("BLENDWEIGHT"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: offset_of!(GpuCompanionVertex, bone_weights) as u32,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
        ];

        let (pso, pso_depth_prepass, pso_alpha) =
            create_companion_psos(device, &root_sig, &vs_blob, &ps_blob, &input_layout, rtv_format)?;

        let cb_size = (MAX_SUBMESH_CB_DRAWS * align_up(mem::size_of::<CompanionCB>(), 256)) as u64;
        let cb_slots = [
            create_upload_buffer(device, cb_size)?,
            create_upload_buffer(device, cb_size)?,
            create_upload_buffer(device, cb_size)?,
        ];
        let mut cb_ptrs = [ptr::null_mut(); NUM_RING_SLOTS];
        for i in 0..NUM_RING_SLOTS {
            let mut p = ptr::null_mut();
            cb_slots[i]
                .Map(0, None, Some(&mut p))
                .map_err(|e| format!("Companion CB Map[{i}] failed: {e:?}"))?;
            cb_ptrs[i] = p as *mut u8;
        }

        logging::log_info(&format!(
            "GpuCompanionRenderer initialized (rtv_fmt={rtv_format:?}, Reverse-Z self-depth + scene occlusion, 3-model static cache)"
        ));
        Ok(Self {
            device_raw: device.as_raw() as usize,
            rtv_format,
            srv_heap,
            srv_inc_size,
            dsv_heap,
            self_depth: None,
            root_sig,
            pso,
            pso_depth_prepass,
            pso_alpha,
            cb_slots,
            cb_ptrs,
            models: std::array::from_fn(|_| None),
            retiring: Vec::new(),
            bound_depth_raw: 0,
            bound_depth_fmt: DXGI_FORMAT_UNKNOWN,
            cached_sub: CompanionFrameSubmission::default(),
            first_draw_logged: false,
        })
    }

    unsafe fn ensure_self_depth(
        &mut self,
        device: &ID3D12Device,
        w: u32,
        h: u32,
        frame_index: u64,
    ) -> Result<(), String> {
        if let Some((_, cw, ch)) = self.self_depth {
            if cw == w && ch == h {
                return Ok(());
            }
        }
        if let Some((old, _, _)) = self.self_depth.take() {
            self.retiring
                .push((frame_index.saturating_add(GPU_RETIRE_FRAME_LAG), old));
        }
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
            MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
            CreationNodeMask: 0,
            VisibleNodeMask: 0,
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Alignment: 0,
            Width: w as u64,
            Height: h,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_D32_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL,
        };
        let clear = D3D12_CLEAR_VALUE {
            Format: DXGI_FORMAT_D32_FLOAT,
            Anonymous: D3D12_CLEAR_VALUE_0 {
                DepthStencil: D3D12_DEPTH_STENCIL_VALUE {
                    Depth: 0.0,
                    Stencil: 0,
                },
            },
        };
        let mut res: Option<ID3D12Resource> = None;
        device
            .CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_DEPTH_WRITE,
                Some(&clear),
                &mut res,
            )
            .map_err(|e| format!("Companion self-depth alloc ({w}x{h}) failed: {e:?}"))?;
        let res = res.ok_or("Companion self-depth resource null")?;
        let dsv_desc = D3D12_DEPTH_STENCIL_VIEW_DESC {
            Format: DXGI_FORMAT_D32_FLOAT,
            ViewDimension: D3D12_DSV_DIMENSION_TEXTURE2D,
            Flags: D3D12_DSV_FLAG_NONE,
            Anonymous: D3D12_DEPTH_STENCIL_VIEW_DESC_0 {
                Texture2D: D3D12_TEX2D_DSV { MipSlice: 0 },
            },
        };
        let dsv_handle = self.dsv_heap.GetCPUDescriptorHandleForHeapStart();
        d3d12_hooks::with_internal_dsv_guard(|| {
            device.CreateDepthStencilView(&res, Some(&dsv_desc), dsv_handle);
        });
        self.self_depth = Some((res, w, h));
        Ok(())
    }

    unsafe fn ensure_scene_depth_srv(
        &mut self,
        device: &ID3D12Device,
        depth_res: &ID3D12Resource,
        depth_raw: usize,
        srv_fmt: DXGI_FORMAT,
    ) {
        if self.bound_depth_raw == depth_raw && self.bound_depth_fmt == srv_fmt {
            return;
        }
        let srv_desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: srv_fmt,
            ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D12_TEX2D_SRV {
                    MostDetailedMip: 0,
                    MipLevels: 1,
                    PlaneSlice: 0,
                    ResourceMinLODClamp: 0.0,
                },
            },
        };
        let cpu_h = self.srv_heap.GetCPUDescriptorHandleForHeapStart();
        device.CreateShaderResourceView(depth_res, Some(&srv_desc), cpu_h);
        self.bound_depth_raw = depth_raw;
        self.bound_depth_fmt = srv_fmt;
    }

    unsafe fn ensure_model_uploaded(
        &mut self,
        device: &ID3D12Device,
        cmd_list: &ID3D12GraphicsCommandList,
        bundle: &CompanionModelBundle,
        orig_barrier: ResourceBarrierFn,
        frame_index: u64,
    ) -> Result<(), String> {
        let idx = model_slot_index(bundle.model);
        if self.models[idx].is_some() {
            return Ok(());
        }
        if bundle.mdl.lod0_meshes.is_empty() {
            return Err("Companion MDL has no LOD0 meshes".to_string());
        }
        let max_subs = model_max_submesh_slots(bundle.model);
        let base_slot = model_base_srv_slot(bundle.model);
        let retire_at = frame_index.saturating_add(GPU_RETIRE_FRAME_LAG);
        let mut submeshes = Vec::with_capacity(bundle.mdl.lod0_meshes.len().min(max_subs));
        let mut total_verts = 0usize;
        let mut total_tris = 0usize;

        for (sub_idx, mesh) in bundle.mdl.lod0_meshes.iter().take(max_subs).enumerate() {
            let gpu_verts: Vec<GpuCompanionVertex> = mesh
                .vertices
                .iter()
                .map(|v| GpuCompanionVertex {
                    pos: v.position,
                    normal: v.normal,
                    tangent: v.tangent,
                    color: v.color,
                    uv: v.uv0,
                    bone_indices: v.bone_indices.map(u32::from),
                    bone_weights: v.bone_weights,
                })
                .collect();
            let vb_bytes = slice::from_raw_parts(
                gpu_verts.as_ptr() as *const u8,
                gpu_verts.len() * mem::size_of::<GpuCompanionVertex>(),
            );
            let ib_bytes = slice::from_raw_parts(
                mesh.indices.as_ptr() as *const u8,
                mesh.indices.len() * mem::size_of::<u16>(),
            );
            let (vb, vb_stage) = upload_static_buffer(
                device,
                cmd_list,
                vb_bytes,
                D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER,
                orig_barrier,
            )?;
            let (ib, ib_stage) = upload_static_buffer(
                device,
                cmd_list,
                ib_bytes,
                D3D12_RESOURCE_STATE_INDEX_BUFFER,
                orig_barrier,
            )?;
            self.retiring.push((retire_at, vb_stage));
            self.retiring.push((retire_at, ib_stage));

            let mat = bundle
                .materials
                .get(mesh.material_index)
                .or_else(|| bundle.materials.first())
                .ok_or("Companion model has no materials")?;
            let sub_srv_slot = base_slot + (sub_idx as u32) * 4;
            let tex_refs = [
                &mat.tex_diffuse,
                &mat.tex_normal,
                &mat.tex_specular,
                &mat.tex_id,
            ];
            let mut gpu_texs = Vec::with_capacity(4);
            for (ti, tex) in tex_refs.iter().enumerate() {
                let (gt, st) = upload_static_texture(
                    device,
                    cmd_list,
                    &self.srv_heap,
                    sub_srv_slot + ti as u32,
                    self.srv_inc_size,
                    tex,
                    orig_barrier,
                )?;
                gpu_texs.push(gt);
                self.retiring.push((retire_at, st));
            }
            let textures: [ID3D12Resource; 4] = gpu_texs
                .try_into()
                .map_err(|_| "expected 4 companion textures")?;

            let mut cs_diffuse = [[1.0, 1.0, 1.0, 4.0]; 32];
            let mut cs_specular = [[0.04, 0.04, 0.04, 1.0]; 32];
            let mut cs_emissive = [[0.0, 0.0, 0.0, 0.0]; 32];
            for (r, row) in mat.mtrl.color_set_rows.iter().enumerate().take(32) {
                cs_diffuse[r] = [row.diffuse[0], row.diffuse[1], row.diffuse[2], row.specular_power];
                cs_specular[r] = [row.specular[0], row.specular[1], row.specular[2], row.gloss_scale];
                cs_emissive[r] = [row.emissive[0], row.emissive[1], row.emissive[2], 0.0];
            }
            let shade_params = [
                if mat.is_zero_albedo_shadow { 1.0 } else { 0.0 },
                1.0,
                if mat.is_zero_albedo_emissive { 1.0 } else { 0.0 },
                0.0,
            ];
            total_verts += gpu_verts.len();
            total_tris += mesh.indices.len() / 3;
            submeshes.push(GpuCompanionSubmesh {
                vb,
                ib,
                vertex_count: gpu_verts.len() as u32,
                index_count: mesh.indices.len() as u32,
                _textures: textures,
                base_srv_slot: sub_srv_slot,
                cs_diffuse,
                cs_specular,
                cs_emissive,
                alpha_threshold: mat.mtrl.alpha_threshold,
                shade_params,
            });
        }

        logging::log_info(&format!(
            "Companion3D static GPU upload ONCE [{:?}]: submeshes={} verts={} tris={} base_srv={}",
            bundle.model,
            submeshes.len(),
            total_verts,
            total_tris,
            base_slot,
        ));
        self.models[idx] = Some(GpuCompanionModel { submeshes });
        Ok(())
    }

    unsafe fn gpu_handle_for_slot(&self, slot: u32) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        let mut h = self.srv_heap.GetGPUDescriptorHandleForHeapStart();
        h.ptr += (slot as u64) * (self.srv_inc_size as u64);
        h
    }
}

/// Record the 3D skinned companion pass inside `ring_pass::record_into_cmd_list` (`6a.5`,
/// right after `6a Ring` and before `6b AVFX`).
pub unsafe fn record_into_shared_3d_pass(
    device: &ID3D12Device,
    cmd_list: &ID3D12GraphicsCommandList,
    rtv_handle: D3D12_CPU_DESCRIPTOR_HANDLE,
    rt_w: u32,
    rt_h: u32,
    rtv_fmt: DXGI_FORMAT,
    depth_res: Option<(&ID3D12Resource, usize, DXGI_FORMAT)>,
    orig_barrier: ResourceBarrierFn,
) {
    let mut guard = COMPANION_RENDERER.lock();
    let needs_recreate = match guard.as_ref() {
        None => true,
        Some(r) => r.device_raw != (device.as_raw() as usize) || r.rtv_format != rtv_fmt,
    };
    if needs_recreate {
        match GpuCompanionRenderer::new(device, rtv_fmt) {
            Ok(r) => *guard = Some(r),
            Err(e) => {
                logging::log_error(&format!("GpuCompanionRenderer init failed: {e}"));
                return;
            }
        }
    }
    let Some(renderer) = guard.as_mut() else {
        return;
    };

    if let Some(mut g) = PENDING_FRAME.try_lock() {
        if g.dirty {
            std::mem::swap(&mut renderer.cached_sub, &mut g.sub);
            g.dirty = false;
        }
    }
    if renderer
        .cached_sub
        .draws
        .iter()
        .flatten()
        .all(|d| d.alpha <= 0.001)
    {
        return;
    }

    let frame_index = renderer.cached_sub.frame_index;
    renderer
        .retiring
        .retain(|(retire_at, _)| frame_index < *retire_at);

    if let Err(e) = renderer.ensure_self_depth(device, rt_w, rt_h, frame_index) {
        logging::log_error(&e);
        return;
    }

    for i in 0..MAX_DRAWS {
        let Some(draw) = &renderer.cached_sub.draws[i] else { continue };
        if renderer.models[model_slot_index(draw.bundle.model)].is_none() {
            let bundle = Arc::clone(&draw.bundle);
            if let Err(e) = renderer.ensure_model_uploaded(device, cmd_list, &bundle, orig_barrier, frame_index) {
                logging::log_error(&format!("Companion3D upload failed: {e}"));
            }
        }
    }

    let has_depth = if let Some((d_res, d_raw, d_fmt)) = depth_res {
        renderer.ensure_scene_depth_srv(device, d_res, d_raw, d_fmt);
        true
    } else {
        false
    };

    let sub = &renderer.cached_sub;
    let slot = (frame_index as usize) % NUM_RING_SLOTS;
    let occlusion_flag = if sub.depth_occlusion && has_depth {
        1.0f32
    } else {
        0.0f32
    };

    let self_dsv = renderer.dsv_heap.GetCPUDescriptorHandleForHeapStart();
    cmd_list.ClearDepthStencilView(self_dsv, D3D12_CLEAR_FLAG_DEPTH, 0.0, 0, None);
    cmd_list.OMSetRenderTargets(1, Some(&rtv_handle), false, Some(&self_dsv));
    cmd_list.RSSetViewports(&[D3D12_VIEWPORT {
        TopLeftX: 0.0,
        TopLeftY: 0.0,
        Width: rt_w as f32,
        Height: rt_h as f32,
        MinDepth: 0.0,
        MaxDepth: 1.0,
    }]);
    cmd_list.RSSetScissorRects(&[RECT {
        left: 0,
        top: 0,
        right: rt_w as i32,
        bottom: rt_h as i32,
    }]);

    cmd_list.SetGraphicsRootSignature(&renderer.root_sig);
    cmd_list.SetDescriptorHeaps(&[Some(renderer.srv_heap.clone())]);
    // Keep the depth buffer across all draws/submeshes and never overwrite an in-flight CBV slice.
    let cb_stride = align_up(mem::size_of::<CompanionCB>(), 256);
    let mut cb_cursor = 0usize;
    let mut opaque_items: Vec<(&GpuCompanionSubmesh, usize, SkinnedModel)> = Vec::new();
    let mut alpha_items: Vec<(&GpuCompanionSubmesh, usize, SkinnedModel)> = Vec::new();

    for draw in sub.draws.iter().flatten() {
        let alpha = draw.alpha.clamp(0.0, 1.0);
        if alpha <= 0.001 {
            continue;
        }
        let Some(gpu_model) = &renderer.models[model_slot_index(draw.bundle.model)] else {
            continue;
        };
        let mut skin_cols = [[[0.0f32; 4]; 4]; MAX_COMPANION_BONES];
        for (bi, m) in draw.skin_world_mats.iter().enumerate() {
            skin_cols[bi] = m.to_cols_array_2d();
        }
        for submesh in &gpu_model.submeshes {
            if cb_cursor >= MAX_SUBMESH_CB_DRAWS {
                break;
            }
            let offset = cb_cursor * cb_stride;
            cb_cursor += 1;
            let mut shade_params = submesh.shade_params;
            shade_params[1] = alpha;
            let cb = CompanionCB {
                view_proj: sub.view_proj.to_cols_array_2d(),
                skin_world: skin_cols,
                camera_pos_occ: [
                    sub.camera_pos.x,
                    sub.camera_pos.y,
                    sub.camera_pos.z,
                    occlusion_flag,
                ],
                screen_params: [
                    1.0 / (rt_w as f32),
                    1.0 / (rt_h as f32),
                    sub.depth_bias,
                    submesh.alpha_threshold,
                ],
                shade_params,
                cs_diffuse: submesh.cs_diffuse,
                cs_specular: submesh.cs_specular,
                cs_emissive: submesh.cs_emissive,
            };
            ptr::write(renderer.cb_ptrs[slot].add(offset) as *mut CompanionCB, cb);
            if alpha < 0.999 {
                alpha_items.push((submesh, offset, draw.bundle.model));
            } else {
                opaque_items.push((submesh, offset, draw.bundle.model));
            }
        }
    }

    let mut first_logged = renderer.first_draw_logged;
    let issue_draw = |submesh: &GpuCompanionSubmesh, offset: usize| {
        cmd_list.SetGraphicsRootConstantBufferView(
            0,
            renderer.cb_slots[slot].GetGPUVirtualAddress() + offset as u64,
        );
        cmd_list.SetGraphicsRootDescriptorTable(1, renderer.gpu_handle_for_slot(0));
        cmd_list.SetGraphicsRootDescriptorTable(2, renderer.gpu_handle_for_slot(submesh.base_srv_slot));
        cmd_list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        cmd_list.IASetVertexBuffers(
            0,
            Some(&[D3D12_VERTEX_BUFFER_VIEW {
                BufferLocation: submesh.vb.GetGPUVirtualAddress(),
                SizeInBytes: submesh.vertex_count * (mem::size_of::<GpuCompanionVertex>() as u32),
                StrideInBytes: mem::size_of::<GpuCompanionVertex>() as u32,
            }]),
        );
        cmd_list.IASetIndexBuffer(Some(&D3D12_INDEX_BUFFER_VIEW {
            BufferLocation: submesh.ib.GetGPUVirtualAddress(),
            SizeInBytes: submesh.index_count * (mem::size_of::<u16>() as u32),
            Format: DXGI_FORMAT_R16_UINT,
        }));
        cmd_list.DrawIndexedInstanced(submesh.index_count, 1, 0, 0, 0);
    };

    if !opaque_items.is_empty() {
        cmd_list.SetPipelineState(&renderer.pso);
        for &(submesh, offset, model) in &opaque_items {
            issue_draw(submesh, offset);
            if !first_logged {
                first_logged = true;
                logging::log_info(&format!(
                    "Companion3D FIRST DRAW recorded: model={model:?} rt={rt_w}x{rt_h} occ={occlusion_flag} tris={}",
                    submesh.index_count / 3
                ));
            }
        }
    }
    if !alpha_items.is_empty() {
        // Two-pass translucent fade: self-depth prepass (ColorWriteMask=0) eliminates internal
        // overlap artifacts, then single-layer SrcAlpha/InvSrcAlpha blend on frontmost surface.
        cmd_list.SetPipelineState(&renderer.pso_depth_prepass);
        for &(submesh, offset, _) in &alpha_items {
            issue_draw(submesh, offset);
        }
        cmd_list.SetPipelineState(&renderer.pso_alpha);
        for &(submesh, offset, model) in &alpha_items {
            issue_draw(submesh, offset);
            if !first_logged {
                first_logged = true;
                logging::log_info(&format!(
                    "Companion3D FIRST DRAW recorded (alpha): model={model:?} rt={rt_w}x{rt_h} occ={occlusion_flag} tris={}",
                    submesh.index_count / 3
                ));
            }
        }
    }
    renderer.first_draw_logged = first_logged;
}

unsafe fn create_companion_psos(
    device: &ID3D12Device,
    root_sig: &ID3D12RootSignature,
    vs_blob: &ID3DBlob,
    ps_blob: &ID3DBlob,
    input_layout: &[D3D12_INPUT_ELEMENT_DESC],
    rtv_format: DXGI_FORMAT,
) -> Result<(ID3D12PipelineState, ID3D12PipelineState, ID3D12PipelineState), String> {
    let build = |blend: D3D12_RENDER_TARGET_BLEND_DESC,
                 depth_write: D3D12_DEPTH_WRITE_MASK,
                 label: &str|
     -> Result<ID3D12PipelineState, String> {
        let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            pRootSignature: ManuallyDrop::new(Some(root_sig.clone())),
            VS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: vs_blob.GetBufferPointer(),
                BytecodeLength: vs_blob.GetBufferSize(),
            },
            PS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: ps_blob.GetBufferPointer(),
                BytecodeLength: ps_blob.GetBufferSize(),
            },
            BlendState: D3D12_BLEND_DESC {
                AlphaToCoverageEnable: false.into(),
                IndependentBlendEnable: false.into(),
                RenderTarget: [
                    blend,
                    Default::default(),
                    Default::default(),
                    Default::default(),
                    Default::default(),
                    Default::default(),
                    Default::default(),
                    Default::default(),
                ],
            },
            SampleMask: u32::MAX,
            RasterizerState: D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID,
                CullMode: D3D12_CULL_MODE_NONE, // characterlegacy.shpk mat_flags=0x0D two-sided wings
                // Companion world matrix applies scale(-1,1,1) (det=-1) from FFXIV RH -> ER LH,
                // reversing triangle winding to CCW on front faces.
                FrontCounterClockwise: true.into(),
                DepthBias: 0,
                DepthBiasClamp: 0.0,
                SlopeScaledDepthBias: 0.0,
                DepthClipEnable: true.into(),
                MultisampleEnable: false.into(),
                AntialiasedLineEnable: false.into(),
                ForcedSampleCount: 0,
                ConservativeRaster: D3D12_CONSERVATIVE_RASTERIZATION_MODE_OFF,
            },
            DepthStencilState: D3D12_DEPTH_STENCIL_DESC {
                DepthEnable: true.into(),
                DepthWriteMask: depth_write,
                DepthFunc: D3D12_COMPARISON_FUNC_GREATER_EQUAL, // Reverse-Z hardware self-depth!
                StencilEnable: false.into(),
                ..Default::default()
            },
            InputLayout: D3D12_INPUT_LAYOUT_DESC {
                pInputElementDescs: input_layout.as_ptr(),
                NumElements: input_layout.len() as u32,
            },
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            NumRenderTargets: 1,
            DSVFormat: DXGI_FORMAT_D32_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        desc.RTVFormats[0] = rtv_format;
        let res = device
            .CreateGraphicsPipelineState(&desc)
            .map_err(|e| format!("Companion CreateGraphicsPipelineState({label}) failed: {e:?}"));
        let _ = ManuallyDrop::into_inner(desc.pRootSignature);
        res
    };

    let opaque = build(
        D3D12_RENDER_TARGET_BLEND_DESC {
            BlendEnable: false.into(),
            RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
            ..Default::default()
        },
        D3D12_DEPTH_WRITE_MASK_ALL,
        "opaque",
    )?;
    let depth_prepass = build(
        D3D12_RENDER_TARGET_BLEND_DESC {
            BlendEnable: false.into(),
            RenderTargetWriteMask: 0,
            ..Default::default()
        },
        D3D12_DEPTH_WRITE_MASK_ALL,
        "depth_prepass",
    )?;
    let alpha = build(
        D3D12_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D12_BLEND_SRC_ALPHA,
            DestBlend: D3D12_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D12_BLEND_OP_ADD,
            SrcBlendAlpha: D3D12_BLEND_ONE,
            DestBlendAlpha: D3D12_BLEND_INV_SRC_ALPHA,
            BlendOpAlpha: D3D12_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
            ..Default::default()
        },
        D3D12_DEPTH_WRITE_MASK_ZERO,
        "alpha",
    )?;
    Ok((opaque, depth_prepass, alpha))
}

#[cfg(test)]
#[path = "renderer_tests.rs"]
mod tests;
