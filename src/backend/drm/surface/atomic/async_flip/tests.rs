use super::*;
use crate::backend::drm::error::AccessError;

fn failure(errno: i32) -> Error {
    Error::Access(AccessError {
        errmsg: "test submission refused",
        dev: None,
        source: std::io::Error::from_raw_os_error(errno),
    })
}

const REGULAR: Flags = Flags::NONBLOCK.union(Flags::PAGE_FLIP_EVENT);
const TEST: Flags = Flags::TEST_ONLY.union(Flags::PAGE_FLIP_ASYNC);
const ASYNC: Flags = REGULAR.union(Flags::PAGE_FLIP_ASYNC);

#[test]
fn exact_test_and_commit_have_distinct_flags() {
    let mut calls = Vec::new();
    let (rejection, result) = submit_with_fallback(REGULAR, |flags| {
        calls.push(flags);
        Ok(())
    });
    assert!(rejection.is_none() && result.is_ok());
    assert_eq!(calls, [TEST, ASYNC]);
}

#[test]
fn only_hard_rejections_retry_the_same_request_once() {
    for (reject, stage, expected) in [
        (TEST, AsyncRejection::Test, &[TEST, REGULAR][..]),
        (ASYNC, AsyncRejection::Commit, &[TEST, ASYNC, REGULAR][..]),
    ] {
        let mut calls = Vec::new();
        let (rejection, result) = submit_with_fallback(REGULAR, |flags| {
            calls.push(flags);
            if flags == reject {
                Err(failure(libc::EINVAL))
            } else if flags == REGULAR {
                Err(failure(libc::EBUSY))
            } else {
                Ok(())
            }
        });
        assert_eq!(rejection, Some(stage));
        assert!(
            matches!(result, Err(Error::Access(error)) if error.source.raw_os_error() == Some(libc::EBUSY))
        );
        assert_eq!(calls, expected);
    }
}

#[test]
fn transient_and_access_failures_do_not_trigger_fallback() {
    for errno in [
        libc::EAGAIN,
        libc::EBUSY,
        libc::ENOMEM,
        libc::EACCES,
        libc::ENODEV,
    ] {
        for (fail, expected) in [(TEST, &[TEST][..]), (ASYNC, &[TEST, ASYNC][..])] {
            let mut calls = Vec::new();
            let (rejection, result) = submit_with_fallback(REGULAR, |flags| {
                calls.push(flags);
                if flags == fail {
                    Err(failure(errno))
                } else {
                    Ok(())
                }
            });
            assert!(rejection.is_none());
            assert!(
                matches!(result, Err(Error::Access(error)) if error.source.raw_os_error() == Some(errno))
            );
            assert_eq!(calls, expected);
        }
    }
}
