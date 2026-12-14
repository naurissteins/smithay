use super::{layout::*, *};

#[test]
fn explicit_dmabuf_modifier_uses_the_exported_fourcc() {
    let framebuffer = DrmFormat {
        code: DrmFourcc::Xrgb8888,
        modifier: DrmModifier::Invalid,
    };
    let allocation = DrmFormat {
        code: DrmFourcc::Argb8888,
        modifier: DrmModifier::Linear,
    };
    assert_eq!(
        allocation_format(framebuffer, allocation),
        DrmFormat {
            modifier: DrmModifier::Linear,
            ..framebuffer
        }
    );
    assert_eq!(
        allocation_format(
            framebuffer,
            DrmFormat {
                modifier: DrmModifier::Invalid,
                ..allocation
            }
        ),
        framebuffer
    );
}

fn key(pitch: u32) -> UpdateKey {
    let format = DrmFormat {
        code: DrmFourcc::Xrgb8888,
        modifier: DrmModifier::Linear,
    };
    UpdateKey {
        primary: PrimaryState {
            properties: PlaneProperties {
                src: Rectangle::from_size((2560.0, 1440.0).into()),
                dst: Rectangle::from_size((2560, 1440).into()),
                transform: Transform::Normal,
                alpha: 1.0,
                format,
            },
            layout: BufferLayout {
                size: (2560, 1440).into(),
                format,
                pitches_and_offsets: SmallVec::from_slice(&[(pitch, 0)]),
                client: true,
            },
            framebuffer_format: format,
        },
        damage_clips: true,
        sync: true,
    }
}

#[test]
fn hard_rejection_requires_matching_completion_and_latches_only_that_layout() {
    let mut state = SubmissionState::default();
    state.reject(key(10240));
    let fallback = state.receipt(PresentationMode::Asynchronous, Some(Fallback::CommitRejected));
    assert!(!state.synchronized);
    state.completed(fallback, || Some(key(10240)));
    assert!(state.synchronized);
    assert_eq!(state.rejected.as_ref(), Some(&key(10240)));

    let regular = state.receipt(PresentationMode::Synchronized, None);
    state.completed(regular, || Some(key(10560)));
    assert!(state.rejected.is_none());
}

#[test]
fn reset_discards_the_latch_and_stale_or_async_completions_cannot_enable_async() {
    let mut state = SubmissionState::default();
    state.reject(key(10240));
    let stale = state.receipt(PresentationMode::Synchronized, None);
    state.invalidate();
    state.completed(stale, || {
        panic!("a stale event must not inspect the current frame")
    });
    let async_receipt = state.receipt(PresentationMode::Asynchronous, None);
    state.completed(async_receipt, || {
        panic!("an async event must not inspect the current frame")
    });
    assert!(!state.synchronized);
    assert!(state.rejected.is_none());
}

#[test]
fn vrr_changes_require_a_new_synchronized_completion() {
    let mut state = SubmissionState::default();
    state.completed(state.receipt(PresentationMode::Synchronized, None), || None);
    assert!(state.synchronized);
    let pending = state.receipt(PresentationMode::Synchronized, None);

    // Enable and disable VRR before a pending regular flip completes.
    state.observe_vrr_generation(2);
    assert!(!state.synchronized);
    state.completed(pending, || None);
    assert!(!state.synchronized);

    let regular = state.receipt(PresentationMode::Synchronized, None);
    state.observe_vrr_generation(2);
    assert!(!state.synchronized);
    state.completed(regular, || None);
    state.observe_vrr_generation(2);
    assert!(state.synchronized);
}
