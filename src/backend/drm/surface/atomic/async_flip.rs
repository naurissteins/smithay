use drm::control::AtomicCommitFlags as Flags;

use super::Error;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::backend::drm) enum AsyncRejection {
    Test,
    Commit,
}

pub(super) fn submit_with_fallback(
    regular: Flags,
    mut submit: impl FnMut(Flags) -> Result<(), Error>,
) -> (Option<AsyncRejection>, Result<(), Error>) {
    for (flags, stage) in [
        (Flags::TEST_ONLY, AsyncRejection::Test),
        (regular, AsyncRejection::Commit),
    ] {
        if let Err(error) = submit(flags | Flags::PAGE_FLIP_ASYNC) {
            match &error {
                Error::Access(access)
                    if matches!(
                        access.source.raw_os_error(),
                        Some(libc::EINVAL | libc::EOPNOTSUPP)
                    ) =>
                {
                    return (Some(stage), submit(regular));
                }
                _ => return (None, Err(error)),
            }
        }
    }
    (None, Ok(()))
}

#[cfg(test)]
mod tests;
