use super::super::*;

#[derive(Debug, PartialEq)]
pub(super) struct BufferLayout {
    pub(super) size: Size<i32, BufferCoords>,
    pub(super) format: DrmFormat,
    pub(super) pitches_and_offsets: SmallVec<[(u32, u32); 4]>,
    pub(super) client: bool,
}

impl BufferLayout {
    fn read<B: Buffer + AsDmabuf, F: Framebuffer>(buffer: &DrmScanoutBuffer<B, F>) -> Option<Self> {
        let (dma, client) = match &buffer.buffer {
            ScanoutBuffer::Swapchain(slot) => (slot.export().ok()?, false),
            ScanoutBuffer::Wayland(buffer) => {
                (crate::wayland::dmabuf::get_dmabuf(buffer).ok()?.clone(), true)
            }
            ScanoutBuffer::Cursor(_) => return None,
        };
        Some(Self {
            size: dma.size(),
            format: allocation_format(buffer.format(), dma.format()),
            pitches_and_offsets: dma.strides().zip(dma.offsets()).collect(),
            client,
        })
    }
}

pub(super) fn allocation_format(framebuffer: DrmFormat, allocation: DrmFormat) -> DrmFormat {
    // GBM can omit the modifier on an imported framebuffer. The DMA-BUF still carries it
    DrmFormat {
        code: framebuffer.code,
        modifier: allocation.modifier,
    }
}

#[derive(Debug, PartialEq)]
pub(super) struct PrimaryState {
    pub(super) properties: PlaneProperties,
    pub(super) layout: BufferLayout,
    pub(super) framebuffer_format: DrmFormat,
}

#[derive(Debug, PartialEq)]
pub(super) struct UpdateKey {
    pub(super) primary: PrimaryState,
    pub(super) damage_clips: bool,
    pub(super) sync: bool,
}

impl UpdateKey {
    pub(super) fn from_frame<B: Buffer + AsDmabuf, F: Framebuffer>(
        frame: &FrameState<B, F>,
        primary: plane::Handle,
    ) -> Option<Self> {
        if frame
            .planes
            .iter()
            .any(|(plane, state)| *plane != primary && state.config.is_some())
        {
            return None;
        }
        let config = frame.plane_state(primary)?.config.as_ref()?;
        Some(Self {
            primary: PrimaryState {
                properties: config.properties,
                layout: BufferLayout::read(&config.buffer)?,
                framebuffer_format: config.buffer.format(),
            },
            damage_clips: config.damage_clips.is_some(),
            sync: config.sync.is_some(),
        })
    }
}
