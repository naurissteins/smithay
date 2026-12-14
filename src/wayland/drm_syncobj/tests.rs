use std::{fs::OpenOptions, io, os::fd::OwnedFd, os::unix::net::UnixStream, sync::Arc};

use drm::control::Device;
use wayland_server::{
    Client, DataInit, Dispatch, Display, DisplayHandle,
    backend::ClientData,
    protocol::wl_buffer::{self, WlBuffer},
};

use super::{DrmSyncPoint, DrmSyncobjCachedState, DrmTimeline};
use crate::{
    backend::{drm::DrmDeviceFd, renderer::utils::Buffer},
    utils::DeviceFd,
    wayland::compositor::{Cacheable, MultiCache},
};

fn device() -> io::Result<DrmDeviceFd> {
    let path = std::env::var_os("SMITHAY_TEST_RENDER_NODE")
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "set SMITHAY_TEST_RENDER_NODE"))?;
    let file = OpenOptions::new().read(true).write(true).open(path)?;
    Ok(DrmDeviceFd::new(DeviceFd::from(OwnedFd::from(file))))
}

fn timeline(device: &DrmDeviceFd) -> io::Result<DrmTimeline> {
    let handle = device.create_syncobj(false)?;
    let fd = device.syncobj_to_fd(handle, false);
    device.destroy_syncobj(handle)?;
    DrmTimeline::new(device, fd?)
}

fn state(acquire: &DrmTimeline, release: &DrmTimeline, point: u64) -> DrmSyncobjCachedState {
    DrmSyncobjCachedState {
        acquire_point: Some(DrmSyncPoint {
            timeline: acquire.clone(),
            point,
        }),
        release_point: Some(DrmSyncPoint {
            timeline: release.clone(),
            point,
        }),
    }
}

#[test]
#[ignore = "requires a DRM render node with timeline syncobjs"]
fn discarded_cached_release_points() -> Result<(), Box<dyn std::error::Error>> {
    let device = device()?;
    let acquire = timeline(&device)?;
    let release = timeline(&device)?;
    let display = Display::<()>::new()?;
    let dh = display.handle();
    let mut cache = MultiCache::new();
    for (point, serial) in [(1, 1), (2, 1), (3, 2)] {
        *cache.get::<DrmSyncobjCachedState>().pending() = state(&acquire, &release, point);
        cache.commit(Some(serial.into()), &dh);
    }
    assert_eq!(release.query_signalled_point()?, 1);
    assert!(
        cache
            .get::<DrmSyncobjCachedState>()
            .pending()
            .release_point
            .is_none()
    );
    assert!(
        cache
            .get::<DrmSyncobjCachedState>()
            .current()
            .release_point
            .is_none()
    );
    drop(cache);
    assert_eq!(release.query_signalled_point()?, 3);
    assert_eq!(acquire.query_signalled_point()?, 0);
    Ok(())
}

#[test]
#[ignore = "requires a DRM render node with timeline syncobjs"]
fn committed_release_is_transferred_until_the_last_buffer_drops() -> Result<(), Box<dyn std::error::Error>> {
    let device = device()?;
    let acquire = timeline(&device)?;
    let release = timeline(&device)?;
    let display = Display::<BufferState>::new()?;
    let mut dh = display.handle();
    let (server, _peer) = UnixStream::pair()?;
    let client = dh.insert_client(server, Arc::new(BufferClient))?;
    let buffer = client.create_resource::<WlBuffer, (), BufferState>(&dh, 1, ())?;
    let mut pending = state(&acquire, &release, 1);
    let committed = pending.commit(&dh);
    drop(pending);
    assert_eq!(release.query_signalled_point()?, 0);
    let mut current = DrmSyncobjCachedState::default();
    committed.merge_into(&mut current, &dh);
    assert_eq!(release.query_signalled_point()?, 0);
    let buffer = Buffer::with_explicit(
        buffer,
        current.acquire_point.take().unwrap(),
        current.release_point.take().unwrap(),
    );
    drop(current);
    let retained = buffer.clone();
    drop(buffer);
    assert_eq!(release.query_signalled_point()?, 0);
    drop(retained);
    assert_eq!(release.query_signalled_point()?, 1);
    assert_eq!(acquire.query_signalled_point()?, 0);
    Ok(())
}

struct BufferState;
struct BufferClient;
impl ClientData for BufferClient {}
impl Dispatch<WlBuffer, ()> for BufferState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &WlBuffer,
        _request: wl_buffer::Request,
        _data: &(),
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
    }
}
