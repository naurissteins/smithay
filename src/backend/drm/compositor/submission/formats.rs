use std::io;

use drm::control::{Device, plane};

use crate::backend::allocator::{Format as DrmFormat, Fourcc, Modifier, format::FormatSet};

/// reads the format and modifier pairs advertised for async flips on a plane
pub fn async_formats(device: &impl Device, plane: plane::Handle) -> io::Result<Option<FormatSet>> {
    let properties = device.get_properties(plane)?;
    let (handles, values) = properties.as_props_and_values();
    for (&handle, &value) in handles.iter().zip(values) {
        let property = device.get_property(handle)?;
        if property.name().to_bytes() == b"IN_FORMATS_ASYNC" {
            if value == 0 {
                return Ok(Some(FormatSet::default()));
            }
            let blob = u32::try_from(value).map_err(|_| invalid())?;
            return decode(&device.get_property_blob(u64::from(blob))?).map(Some);
        }
    }
    Ok(None)
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid IN_FORMATS_ASYNC blob")
}

fn word(data: &[u8], offset: usize) -> io::Result<u32> {
    let bytes = data
        .get(offset..offset.checked_add(4).ok_or_else(invalid)?)
        .ok_or_else(invalid)?;
    Ok(u32::from_ne_bytes(bytes.try_into().map_err(|_| invalid())?))
}

fn wide(data: &[u8], offset: usize) -> io::Result<u64> {
    let bytes = data
        .get(offset..offset.checked_add(8).ok_or_else(invalid)?)
        .ok_or_else(invalid)?;
    Ok(u64::from_ne_bytes(bytes.try_into().map_err(|_| invalid())?))
}

fn region(data: &[u8], offset: u32, count: u32, width: usize) -> io::Result<&[u8]> {
    let length = (count as usize).checked_mul(width).ok_or_else(invalid)?;
    let offset = offset as usize;
    if offset < 24 {
        return Err(invalid());
    }
    data.get(offset..offset.checked_add(length).ok_or_else(invalid)?)
        .ok_or_else(invalid)
}

fn decode(data: &[u8]) -> io::Result<FormatSet> {
    if word(data, 0)? != 1 || word(data, 4)? != 0 {
        return Err(invalid());
    }
    let count = word(data, 8)?;
    let codes = region(data, word(data, 12)?, count, 4)?;
    let modifiers = region(data, word(data, 20)?, word(data, 16)?, 24)?;
    let mut formats = indexmap::IndexSet::new();
    for modifier in modifiers.as_chunks::<24>().0 {
        let bits = wide(modifier, 0)?;
        let base = word(modifier, 8)?;
        let value = Modifier::from(wide(modifier, 16)?);
        for bit in 0..64_u32 {
            if bits & (1_u64 << bit) == 0 {
                continue;
            }
            let index = base
                .checked_add(bit)
                .filter(|index| *index < count)
                .ok_or_else(invalid)?;
            if let Ok(code) = Fourcc::try_from(word(codes, index as usize * 4)?) {
                formats.insert(DrmFormat {
                    code,
                    modifier: value,
                });
            }
        }
    }
    Ok(FormatSet::from_formats(formats))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bad_blob_offsets_and_format_indices_are_errors() {
        assert!(decode(&[]).is_err());
        let mut data = Vec::new();
        for word in [1_u32, 0, 1, 24, 1, 28, Fourcc::Xrgb8888 as u32] {
            data.extend(word.to_ne_bytes());
        }
        data.extend(1_u64.to_ne_bytes());
        data.extend(0_u32.to_ne_bytes());
        data.extend(0_u32.to_ne_bytes());
        data.extend(0_u64.to_ne_bytes());
        assert_eq!(decode(&data).unwrap().iter().count(), 1);
        data[36..40].copy_from_slice(&1_u32.to_ne_bytes());
        assert!(decode(&data).is_err());
        data[12..16].copy_from_slice(&u32::MAX.to_ne_bytes());
        assert!(decode(&data).is_err());
    }
}
