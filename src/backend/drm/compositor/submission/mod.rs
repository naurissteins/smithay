//! Mode-aware atomic page flips, informed by Smithay PRs #1948 and #1949 (MIT)

mod formats;
mod layout;
#[cfg(test)]
mod tests;

use super::*;
use crate::backend::allocator::format::FormatSet;
use crate::backend::drm::surface::{DrmSurfaceInternal, atomic::AsyncRejection};
pub use formats::async_formats;
use layout::UpdateKey;

/// The requested mode or the mode of the ioctl accepted by KMS.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PresentationMode {
    /// a regular presentation synchronized to the output
    #[default]
    Synchronized,
    /// an atomic page flip accepted with `PAGE_FLIP_ASYNC`
    Asynchronous,
}

/// Why an asynchronous request was submitted as a regular flip
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fallback {
    /// Atomic async is unavailable on the device or platform
    Unsupported,
    /// The capability or async format data could not be determined
    CapabilityUnavailable,
    /// The framebuffer format is absent from the advertised async formats
    Format,
    /// The prepared update needs a synchronized mode or plane transition
    Transition,
    /// The current generation needs a synchronized completion first
    Recovery,
    /// KMS already rejected a matching async update
    Latched,
    /// KMS rejected the exact async test
    TestRejected,
    /// KMS rejected the async commit after its test passed
    CommitRejected,
}

/// Mode information attached to one queued frame until completion
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Submission {
    /// The mode requested by the caller
    pub requested: PresentationMode,
    /// The mode accepted by KMS. An async ioctl does not prove a tear occurred
    pub accepted: PresentationMode,
    /// The reason an asynchronous request fell back, if any
    pub fallback: Option<Fallback>,
    /// The compositor's presentation generation at submission
    pub generation: u64,
}

#[derive(Debug)]
enum AsyncSupport {
    Unsupported,
    Unavailable,
    Supported(Option<FormatSet>),
}

impl AsyncSupport {
    fn probe(surface: &DrmSurface) -> Result<Self, DrmError> {
        let result = match surface.get_driver_capability(drm::DriverCapability::AtomicASyncPageFlip) {
            Ok(0) => return Ok(Self::Unsupported),
            Ok(_) => formats::async_formats(surface, surface.plane()),
            Err(error) => Err(error),
        };
        match result {
            Ok(formats) => Ok(Self::Supported(formats)),
            Err(error)
                if error.kind() == ErrorKind::InvalidData
                    || matches!(
                        error.raw_os_error(),
                        Some(libc::EINVAL | libc::ENOENT | libc::ENOTTY | libc::EOPNOTSUPP)
                    ) =>
            {
                debug!(%error, "async page-flip capability data unavailable");
                Ok(Self::Unavailable)
            }
            Err(source) => Err(DrmError::Access(AccessError {
                errmsg: "Reading async page-flip capabilities",
                dev: surface.dev_path(),
                source,
            })),
        }
    }

    fn veto(&self, format: DrmFormat) -> Option<Fallback> {
        match self {
            Self::Unsupported => Some(Fallback::Unsupported),
            Self::Unavailable => Some(Fallback::CapabilityUnavailable),
            Self::Supported(Some(formats)) if !formats.contains(&format) => Some(Fallback::Format),
            Self::Supported(_) => None,
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct SubmissionState {
    generation: u64,
    vrr_generation: usize,
    synchronized: bool,
    rejected: Option<UpdateKey>,
    support: Option<AsyncSupport>,
}

impl SubmissionState {
    pub(super) fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.synchronized = false;
        self.rejected = None;
        self.support = None;
    }

    fn observe_vrr_generation(&mut self, generation: usize) {
        if self.vrr_generation != generation {
            self.vrr_generation = generation;
            self.invalidate();
        }
    }

    fn receipt(&self, requested: PresentationMode, fallback: Option<Fallback>) -> Submission {
        Submission {
            requested,
            accepted: if fallback.is_some() {
                PresentationMode::Synchronized
            } else {
                requested
            },
            fallback,
            generation: self.generation,
        }
    }

    fn veto(&mut self, surface: &DrmSurface, format: DrmFormat) -> Result<Option<Fallback>, DrmError> {
        if let Some(support) = &self.support {
            return Ok(support.veto(format));
        }
        let support = AsyncSupport::probe(surface)?;
        let veto = support.veto(format);
        self.support = Some(support);
        Ok(veto)
    }

    fn reject(&mut self, key: UpdateKey) {
        self.synchronized = false;
        self.rejected = Some(key);
    }

    fn completed(&mut self, submission: Submission, displayed: impl FnOnce() -> Option<UpdateKey>) {
        if submission.generation != self.generation || submission.accepted != PresentationMode::Synchronized {
            return;
        }
        self.synchronized = true;
        if let Some(rejected) = &self.rejected
            && displayed().as_ref() != Some(rejected)
        {
            self.rejected = None;
        }
    }
}

impl<A, F, U, G> DrmCompositor<A, F, U, G>
where
    A: Allocator,
    A::Error: std::error::Error + Send + Sync,
    A::Buffer: AsDmabuf,
    <A::Buffer as AsDmabuf>::Error: std::error::Error + Send + Sync + std::fmt::Debug,
    F: ExportFramebuffer<A::Buffer>,
    F::Framebuffer: std::fmt::Debug + Send + Sync + 'static,
    F::Error: std::error::Error + Send + Sync,
    G: AsFd + Clone,
{
    /// Submits the prepared frame and reports the mode accepted by KMS.
    ///
    /// The compositor must be idle. After acceptance, pass its next page-flip event to
    /// [`Self::frame_submitted_with_mode`] before queueing another frame. As with [`Self::queue_frame`],
    /// the caller must synchronize rendering when [`RenderFrameResult::needs_sync`] says so.
    /// A submission failure consumes the prepared frame. An async incompatibility is retried once
    /// as a regular flip using the original framebuffer and input fence.
    pub fn queue_frame_with_mode(
        &mut self,
        user_data: U,
        mode: PresentationMode,
    ) -> FrameResult<Submission, A, F> {
        if self.pending_frame.is_some() || self.queued_frame.is_some() {
            return Err(DrmError::Access(AccessError {
                errmsg: "Mode-aware submission already has a pending frame",
                dev: self.surface.dev_path(),
                source: std::io::Error::from(ErrorKind::WouldBlock),
            })
            .into());
        }
        self.enqueue_frame(user_data)?;
        self.submit(mode)
    }

    pub(super) fn submit_prepared(
        &mut self,
        frame: &mut PreparedFrame<A, F>,
        requested: PresentationMode,
    ) -> Result<Submission, DrmError> {
        self.refresh_vrr_generation();
        let partial = frame.kind == PreparedFrameKind::Partial;
        if self.surface.commit_pending() {
            self.submission.invalidate();
            frame
                .frame
                .commit(&self.surface, self.supports_fencing, partial, true)?;
            return Ok(self.submission.receipt(
                requested,
                (requested == PresentationMode::Asynchronous).then_some(Fallback::Transition),
            ));
        }

        if requested == PresentationMode::Asynchronous {
            return self.submit_async(frame);
        }
        frame
            .frame
            .page_flip(&self.surface, self.supports_fencing, partial, true)?;
        Ok(self.submission.receipt(requested, None))
    }

    fn submit_async(&mut self, frame: &mut PreparedFrame<A, F>) -> Result<Submission, DrmError> {
        let requested = PresentationMode::Asynchronous;
        let partial = frame.kind == PreparedFrameKind::Partial;
        let fallback = match &*self.surface.internal {
            DrmSurfaceInternal::Atomic(atomic) if cfg!(target_os = "linux") => match self.async_update(frame)
            {
                Ok(key) => {
                    if let Some(veto) = self.submission.veto(&self.surface, key.primary.layout.format)? {
                        veto
                    } else {
                        let (rejection, result) = atomic.page_flip_async(frame.frame.build_planes(
                            &self.surface,
                            self.supports_fencing,
                            partial,
                        ));
                        let fallback = rejection.map(|rejection| {
                            self.submission.reject(key);
                            match rejection {
                                AsyncRejection::Test => Fallback::TestRejected,
                                AsyncRejection::Commit => Fallback::CommitRejected,
                            }
                        });
                        result?;
                        return Ok(self.submission.receipt(requested, fallback));
                    }
                }
                Err(reason) => reason,
            },
            _ => Fallback::Unsupported,
        };
        frame
            .frame
            .page_flip(&self.surface, self.supports_fencing, partial, true)?;
        Ok(self.submission.receipt(requested, Some(fallback)))
    }

    fn async_update(&self, frame: &PreparedFrame<A, F>) -> Result<UpdateKey, Fallback> {
        if frame.kind != PreparedFrameKind::Partial || self.surface.vrr_enabled() {
            return Err(Fallback::Transition);
        }
        if !self.submission.synchronized {
            return Err(Fallback::Recovery);
        }
        let primary = self.surface.plane();
        let next = UpdateKey::from_frame(&frame.frame, primary).ok_or(Fallback::Transition)?;
        let current = UpdateKey::from_frame(&self.current_frame, primary).ok_or(Fallback::Transition)?;
        let framebuffer =
            |state: &CompositorFrameState<A, F>| state.plane_buffer(primary).map(|buffer| *buffer.as_ref());
        if next.primary != current.primary || framebuffer(&frame.frame) == framebuffer(&self.current_frame) {
            return Err(Fallback::Transition);
        }
        if self.submission.rejected.as_ref() == Some(&next) {
            return Err(Fallback::Latched);
        }
        Ok(next)
    }

    pub(super) fn recover_failed_async_submission(&mut self) {
        self.submission.synchronized = false;
        self.reset_buffer_ages();
    }

    pub(super) fn complete_submission(&mut self, submission: Submission) {
        self.refresh_vrr_generation();
        let primary = self.surface.plane();
        self.submission
            .completed(submission, || UpdateKey::from_frame(&self.current_frame, primary));
    }

    fn refresh_vrr_generation(&mut self) {
        if let DrmSurfaceInternal::Atomic(atomic) = &*self.surface.internal {
            self.submission.observe_vrr_generation(atomic.vrr_generation());
        }
    }
}
