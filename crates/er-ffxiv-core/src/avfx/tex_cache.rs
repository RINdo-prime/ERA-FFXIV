//! Same-device static D3D12 `Texture2D` SRV + mipmap cache for AVFX `.atex` textures.
//!
//! Strict Hard Constraints:
//! - Same D3D12 device as Elden Ring / `hudhook` (ZERO D3D11 bridge).
//! - Each unique `.atex` path is uploaded AT MOST ONCE using `CopyTextureRegion` on the
//!   already-open command list, with non-stalling 8-frame retired upload staging buffers
//!   and frame-safe LRU slot recycling (ZERO `SetEventOnCompletion(NULL)`, ZERO CPU readback,
//!   ZERO per-frame re-uploads).
//! - Slot 0 of the shader-visible SRV descriptor heap is reserved for the main scene depth SRV;
//!   Slot 1 holds the 1x1 white fallback texture; Slots `2..8190` (`8,188` dynamic slots) hold
//!   cached AVFX/TargetRing/Omen `Texture2D` SRVs; Slots `8190..8192` are tail-reserved.

use std::collections::HashMap;
use std::mem::ManuallyDrop;
use std::ptr;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::avfx::loader::DecodedAvfxTexture;
use crate::d3d12_hooks::ResourceBarrierFn;
use crate::logging;

/// Slot 0 = scene depth SRV; Slot 1 = fallback 1x1 white texture;
/// Slots 2..8190 (`8,188` slots) = dynamic cached AVFX/TargetRing/Omen textures
/// (fits Scholar + Samurai + Red Mage full union ~2,493 textures with >5,600 headroom + future jobs);
/// Slots 8190..8192 = tail-reserved fixed slots (never evicted by LRU).
pub const DEPTH_SRV_SLOT: u32 = 0;
pub const WHITE_SRV_SLOT: u32 = 1;
pub const FIRST_AVFX_TEX_SLOT: u32 = 2;
pub const AVFX_TEX_SLOT_END: u32 = 8190;
pub const MAX_SRV_SLOTS: u32 = 8192;
pub const AVFX_TEX_SLOT_CAPACITY: usize = (AVFX_TEX_SLOT_END - FIRST_AVFX_TEX_SLOT) as usize;
/// Minimum GPU frame lag (`last_used_frame + 8 < current_frame`) before an evicted texture slot
/// may be recycled or its replaced GPU resource / staging upload buffer may be dropped.
pub const GPU_RETIRE_FRAME_LAG: u64 = 8;

#[derive(Debug, Clone, Copy, Default)]
pub struct TexCacheStats {
    pub cached_textures: usize,
    pub total_uploads: u64,
    pub total_evictions: u64,
    pub pending_retire_buffers: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SlotAcquireDecision {
    AlreadyCached(u32),
    AllocateFresh(u32),
    Evict { victim_path: String, slot: u32 },
    AllSlotsInFlight,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadOutcome {
    Resident(u32),
    Replaced { slot: u32, evicted_path: String },
    DeferredInFlight,
    Failed,
}

struct CachedSlotEntry<R> {
    resource: R,
    srv_slot: u32,
    last_used_frame: u64,
}

/// Pure-logic SRV slot allocator with frame-safe LRU eviction and deferred resource retirement.
/// Reserved slots outside `[first_slot, slot_end)` are structurally excluded from eviction.
pub(crate) struct SrvSlotPool<R> {
    first_slot: u32,
    slot_end: u32,
    next_slot: u32,
    by_path: HashMap<String, CachedSlotEntry<R>>,
    retiring: Vec<(u64, R)>,
    total_uploads: u64,
    total_evictions: u64,
}

impl<R> SrvSlotPool<R> {
    pub(crate) fn new(first_slot: u32, slot_end: u32) -> Self {
        assert!(first_slot < slot_end, "SrvSlotPool requires first_slot < slot_end");
        Self {
            first_slot,
            slot_end,
            next_slot: first_slot,
            by_path: HashMap::with_capacity(((slot_end - first_slot) as usize).min(256)),
            retiring: Vec::new(),
            total_uploads: 0,
            total_evictions: 0,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.by_path.len()
    }

    #[cfg(test)]
    pub(crate) fn capacity(&self) -> usize {
        (self.slot_end - self.first_slot) as usize
    }

    pub(crate) fn total_uploads(&self) -> u64 {
        self.total_uploads
    }

    pub(crate) fn total_evictions(&self) -> u64 {
        self.total_evictions
    }

    pub(crate) fn pending_retire_len(&self) -> usize {
        self.retiring.len()
    }

    pub(crate) fn lookup_slot(&mut self, path: &str, current_frame: u64) -> Option<u32> {
        let entry = self.by_path.get_mut(path)?;
        entry.last_used_frame = entry.last_used_frame.max(current_frame);
        Some(entry.srv_slot)
    }

    pub(crate) fn push_retiring(&mut self, retire_frame: u64, resource: R) {
        self.retiring.push((retire_frame, resource));
    }

    /// Release retired GPU textures & staging buffers guaranteed idle (`retire_frame <= current_frame`).
    pub(crate) fn retire_old(&mut self, current_frame: u64) {
        self.retiring
            .retain(|(retire_frame, _)| *retire_frame > current_frame);
    }

    pub(crate) fn plan_slot(&mut self, path: &str, current_frame: u64) -> SlotAcquireDecision {
        if let Some(entry) = self.by_path.get_mut(path) {
            entry.last_used_frame = entry.last_used_frame.max(current_frame);
            return SlotAcquireDecision::AlreadyCached(entry.srv_slot);
        }
        if self.next_slot < self.slot_end {
            return SlotAcquireDecision::AllocateFresh(self.next_slot);
        }
        // Pool full: recycle the least-recently-used dynamic slot with strictly > 8 frames of GPU idle margin.
        let victim = self
            .by_path
            .iter()
            .filter(|(_, e)| {
                e.srv_slot >= self.first_slot
                    && e.srv_slot < self.slot_end
                    && e.last_used_frame.saturating_add(GPU_RETIRE_FRAME_LAG) < current_frame
            })
            .min_by_key(|(_, e)| (e.last_used_frame, e.srv_slot))
            .map(|(p, e)| (p.clone(), e.srv_slot));
        match victim {
            Some((victim_path, slot)) => SlotAcquireDecision::Evict { victim_path, slot },
            None => SlotAcquireDecision::AllSlotsInFlight,
        }
    }

    pub(crate) fn commit_fresh(
        &mut self,
        path: String,
        slot: u32,
        resource: R,
        staging: R,
        current_frame: u64,
    ) {
        debug_assert!(slot >= self.first_slot && slot < self.slot_end);
        debug_assert_eq!(slot, self.next_slot);
        self.next_slot += 1;
        self.total_uploads += 1;
        self.retiring
            .push((current_frame.saturating_add(GPU_RETIRE_FRAME_LAG), staging));
        self.by_path.insert(
            path,
            CachedSlotEntry {
                resource,
                srv_slot: slot,
                last_used_frame: current_frame,
            },
        );
    }

    pub(crate) fn commit_evict(
        &mut self,
        victim_path: &str,
        new_path: String,
        slot: u32,
        resource: R,
        staging: R,
        current_frame: u64,
    ) {
        debug_assert!(slot >= self.first_slot && slot < self.slot_end);
        let retire_at = current_frame.saturating_add(GPU_RETIRE_FRAME_LAG);
        if let Some(old) = self.by_path.remove(victim_path) {
            debug_assert_eq!(old.srv_slot, slot);
            self.retiring.push((retire_at, old.resource));
        }
        self.retiring.push((retire_at, staging));
        self.total_uploads += 1;
        self.total_evictions += 1;
        self.by_path.insert(
            new_path,
            CachedSlotEntry {
                resource,
                srv_slot: slot,
                last_used_frame: current_frame,
            },
        );
    }
}

pub struct GpuAvfxTexCache {
    pool: SrvSlotPool<ID3D12Resource>,
    descriptor_inc_size: u32,
    white_initialized: bool,
    white_resource: Option<ID3D12Resource>,
}

impl GpuAvfxTexCache {
    pub unsafe fn new(device: &ID3D12Device) -> Self {
        let inc = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
        Self {
            pool: SrvSlotPool::new(FIRST_AVFX_TEX_SLOT, AVFX_TEX_SLOT_END),
            descriptor_inc_size: inc,
            white_initialized: false,
            white_resource: None,
        }
    }

    pub fn stats(&self) -> TexCacheStats {
        TexCacheStats {
            cached_textures: self.pool.len(),
            total_uploads: self.pool.total_uploads(),
            total_evictions: self.pool.total_evictions(),
            pending_retire_buffers: self.pool.pending_retire_len(),
        }
    }

    pub fn descriptor_inc_size(&self) -> u32 {
        self.descriptor_inc_size
    }

    pub fn lookup_slot(&mut self, path: &str, current_frame: u64) -> Option<u32> {
        self.pool.lookup_slot(path, current_frame)
    }

    /// Release staging upload buffers & evicted textures guaranteed GPU-retired (>= 8 frames old).
    pub fn retire_old_uploads(&mut self, current_frame: u64) {
        self.pool.retire_old(current_frame);
    }

    /// Ensure the 1x1 opaque white fallback texture exists at `WHITE_SRV_SLOT`.
    pub unsafe fn ensure_white_fallback(
        &mut self,
        device: &ID3D12Device,
        cmd_list: &ID3D12GraphicsCommandList,
        srv_heap: &ID3D12DescriptorHeap,
        orig_barrier: ResourceBarrierFn,
        current_frame: u64,
    ) {
        if self.white_initialized {
            return;
        }
        let white = DecodedAvfxTexture {
            path: "__builtin_white__".to_string(),
            format_code: 0x1450,
            width: 1,
            height: 1,
            is_bc7: false,
            is_opaque_bc1: false,
            opaque_bc1_has_dark_bg: false,
            mips: vec![(1, 1, vec![255, 255, 255, 255])],
        };
        if let Ok((tex, staging)) = upload_rgba8_texture_2d(
            device,
            cmd_list,
            srv_heap,
            WHITE_SRV_SLOT,
            self.descriptor_inc_size,
            &white,
            orig_barrier,
        ) {
            self.white_resource = Some(tex);
            self.pool
                .push_retiring(current_frame.saturating_add(GPU_RETIRE_FRAME_LAG), staging);
            self.white_initialized = true;
        }
    }

    /// Ensure `tex` is uploaded onto `device` and bound into `srv_heap`.
    /// When the 8,188-slot dynamic pool is full, recycles the oldest LRU slot idle for > 8 frames
    /// and retires its replaced GPU texture cleanly without stalling the Present thread.
    pub unsafe fn ensure_uploaded(
        &mut self,
        device: &ID3D12Device,
        cmd_list: &ID3D12GraphicsCommandList,
        srv_heap: &ID3D12DescriptorHeap,
        tex: &DecodedAvfxTexture,
        orig_barrier: ResourceBarrierFn,
        current_frame: u64,
    ) -> UploadOutcome {
        match self.pool.plan_slot(&tex.path, current_frame) {
            SlotAcquireDecision::AlreadyCached(slot) => UploadOutcome::Resident(slot),
            SlotAcquireDecision::AllSlotsInFlight => {
                logging::log_warn(&format!(
                    "AVFX SRV heap saturated ({}/{} slots all in-flight < {}f) — deferring upload of {}",
                    self.pool.len(),
                    AVFX_TEX_SLOT_CAPACITY,
                    GPU_RETIRE_FRAME_LAG,
                    tex.path
                ));
                UploadOutcome::DeferredInFlight
            }
            SlotAcquireDecision::AllocateFresh(slot) => match upload_rgba8_texture_2d(
                device,
                cmd_list,
                srv_heap,
                slot,
                self.descriptor_inc_size,
                tex,
                orig_barrier,
            ) {
                Ok((gpu_res, staging)) => {
                    self.pool
                        .commit_fresh(tex.path.clone(), slot, gpu_res, staging, current_frame);
                    logging::log_info(&format!(
                        "AVFX static Texture2D uploaded ONCE [slot={slot}, uploads={}]: {} ({}x{}, mips={}, fmt=0x{:04x})",
                        self.pool.total_uploads(),
                        tex.path,
                        tex.width,
                        tex.height,
                        tex.mips.len(),
                        tex.format_code
                    ));
                    UploadOutcome::Resident(slot)
                }
                Err(e) => {
                    logging::log_error(&format!("AVFX Texture2D upload failed for {}: {e}", tex.path));
                    UploadOutcome::Failed
                }
            },
            SlotAcquireDecision::Evict { victim_path, slot } => match upload_rgba8_texture_2d(
                device,
                cmd_list,
                srv_heap,
                slot,
                self.descriptor_inc_size,
                tex,
                orig_barrier,
            ) {
                Ok((gpu_res, staging)) => {
                    self.pool.commit_evict(
                        &victim_path,
                        tex.path.clone(),
                        slot,
                        gpu_res,
                        staging,
                        current_frame,
                    );
                    logging::log_info(&format!(
                        "AVFX LRU recycled [slot={slot}, evictions={}]: {} -> {} (retire@f={})",
                        self.pool.total_evictions(),
                        victim_path,
                        tex.path,
                        current_frame.saturating_add(GPU_RETIRE_FRAME_LAG)
                    ));
                    UploadOutcome::Replaced {
                        slot,
                        evicted_path: victim_path,
                    }
                }
                Err(e) => {
                    logging::log_error(&format!(
                        "AVFX Texture2D LRU upload failed for {} (keeping {}): {e}",
                        tex.path, victim_path
                    ));
                    UploadOutcome::Failed
                }
            },
        }
    }
}

#[inline]
fn align_up(val: usize, align: usize) -> usize {
    (val + align - 1) & !(align - 1)
}

unsafe fn upload_rgba8_texture_2d(
    device: &ID3D12Device,
    cmd_list: &ID3D12GraphicsCommandList,
    srv_heap: &ID3D12DescriptorHeap,
    srv_slot: u32,
    inc_size: u32,
    tex: &DecodedAvfxTexture,
    orig_barrier: ResourceBarrierFn,
) -> Result<(ID3D12Resource, ID3D12Resource), String> {
    let mip_count = tex.mips.len().clamp(1, 16) as u16;
    let dxgi_format = if tex.is_bc7 {
        DXGI_FORMAT_BC7_UNORM
    } else {
        DXGI_FORMAT_R8G8B8A8_UNORM
    };
    let tex_desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Alignment: 0,
        Width: tex.width as u64,
        Height: tex.height,
        DepthOrArraySize: 1,
        MipLevels: mip_count,
        Format: dxgi_format,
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
    let mut gpu_res_opt: Option<ID3D12Resource> = None;
    device
        .CreateCommittedResource(
            &default_heap,
            D3D12_HEAP_FLAG_NONE,
            &tex_desc,
            D3D12_RESOURCE_STATE_COPY_DEST,
            None,
            &mut gpu_res_opt,
        )
        .map_err(|e| format!("CreateCommittedResource(tex2d) failed: {e:?}"))?;
    let gpu_res = gpu_res_opt.ok_or_else(|| "tex2d returned None".to_string())?;

    // Compute staging buffer layout for all mip levels with D3D12 row pitch (256B) & placement (512B) alignment.
    struct MipLayout {
        offset: usize,
        row_pitch: usize,
        src_row_bytes: usize,
        copy_rows: usize,
        fp_width: u32,
        fp_height: u32,
    }
    let mut layouts = Vec::with_capacity(mip_count as usize);
    let mut total_bytes = 0usize;
    for (w, h, _) in tex.mips.iter().take(mip_count as usize) {
        total_bytes = align_up(total_bytes, D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT as usize);
        let (src_row_bytes, copy_rows, fp_width, fp_height) = if tex.is_bc7 {
            let bx = (*w as usize).div_ceil(4);
            let by = (*h as usize).div_ceil(4);
            (bx * 16, by, (bx * 4) as u32, (by * 4) as u32)
        } else {
            ((*w as usize) * 4, *h as usize, *w, *h)
        };
        let row_pitch = align_up(src_row_bytes, D3D12_TEXTURE_DATA_PITCH_ALIGNMENT as usize);
        layouts.push(MipLayout {
            offset: total_bytes,
            row_pitch,
            src_row_bytes,
            copy_rows,
            fp_width,
            fp_height,
        });
        total_bytes += row_pitch * copy_rows;
    }

    let upload_heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_UPLOAD,
        CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
        MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
        CreationNodeMask: 0,
        VisibleNodeMask: 0,
    };
    let upload_desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Alignment: 0,
        Width: total_bytes.max(256) as u64,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_NONE,
    };
    let mut staging_opt: Option<ID3D12Resource> = None;
    device
        .CreateCommittedResource(
            &upload_heap,
            D3D12_HEAP_FLAG_NONE,
            &upload_desc,
            D3D12_RESOURCE_STATE_GENERIC_READ,
            None,
            &mut staging_opt,
        )
        .map_err(|e| format!("CreateCommittedResource(staging) failed: {e:?}"))?;
    let staging = staging_opt.ok_or_else(|| "staging returned None".to_string())?;

    let mut mapped = ptr::null_mut();
    staging
        .Map(0, None, Some(&mut mapped))
        .map_err(|e| format!("staging.Map failed: {e:?}"))?;
    let base_ptr = mapped as *mut u8;

    for (mip_idx, ((_, _, ref pixels), layout)) in
        tex.mips.iter().take(mip_count as usize).zip(&layouts).enumerate()
    {
        for row in 0..layout.copy_rows {
            let dst = base_ptr.add(layout.offset + row * layout.row_pitch);
            let src = pixels.as_ptr().add(row * layout.src_row_bytes);
            ptr::copy_nonoverlapping(src, dst, layout.src_row_bytes);
        }

        let dst_loc = D3D12_TEXTURE_COPY_LOCATION {
            pResource: ManuallyDrop::new(Some(gpu_res.clone())),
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
                    Offset: layout.offset as u64,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                        Format: dxgi_format,
                        Width: layout.fp_width,
                        Height: layout.fp_height,
                        Depth: 1,
                        RowPitch: layout.row_pitch as u32,
                    },
                },
            },
        };
        cmd_list.CopyTextureRegion(&dst_loc, 0, 0, 0, &src_loc, None);
        let _ = ManuallyDrop::into_inner(dst_loc.pResource);
        let _ = ManuallyDrop::into_inner(src_loc.pResource);
    }
    staging.Unmap(0, None);

    // Transition all mip subresources COPY_DEST -> PIXEL_SHADER_RESOURCE via original trampoline.
    let barrier = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: ManuallyDrop::new(Some(gpu_res.clone())),
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: D3D12_RESOURCE_STATE_COPY_DEST,
                StateAfter: D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
            }),
        },
    };
    orig_barrier(windows::core::Interface::as_raw(cmd_list), 1, &barrier);
    let tr = ManuallyDrop::into_inner(barrier.Anonymous.Transition);
    let _ = ManuallyDrop::into_inner(tr.pResource);

    // Create Texture2D SRV at `srv_slot` (strictly validated within 0..MAX_SRV_SLOTS).
    if srv_slot >= MAX_SRV_SLOTS {
        return Err(format!("srv_slot {srv_slot} out of bounds (MAX_SRV_SLOTS={MAX_SRV_SLOTS})"));
    }
    let mut cpu_handle = srv_heap.GetCPUDescriptorHandleForHeapStart();
    cpu_handle.ptr += (srv_slot as usize) * (inc_size as usize);
    let srv_desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: dxgi_format,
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
    device.CreateShaderResourceView(&gpu_res, Some(&srv_desc), cpu_handle);

    Ok((gpu_res, staging))
}
