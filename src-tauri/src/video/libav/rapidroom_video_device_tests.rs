use super::*;

#[test]
fn a_shared_device_outlives_its_eviction() {
    let Some(_serial) = super::super::tests::lock() else {
        eprintln!("skipped: the FFmpeg libraries are not available or were loaded already");
        return;
    };
    let libav = super::super::libav();
    // A plain buffer stands in for a hardware device, under a type the tests never open.
    let kind = AV_HWDEVICE_TYPE_OHCODEC;
    let cached = unsafe { libav.util.av_buffer_alloc(16) };
    assert!(!cached.is_null());
    let data = unsafe { (*cached).data };
    let count = |reference: &BufferRef| unsafe { libav.util.av_buffer_get_ref_count(reference.0) };
    let evict = || {
        DEVICES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(cached_kind, _)| *cached_kind != kind)
    };
    DEVICES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((kind, BufferRef(cached)));

    let first = shared_device(libav, kind).expect("the cached device");
    let second = shared_device(libav, kind).expect("the cached device");
    assert_ne!(first.0, cached);
    assert_ne!(first.0, second.0);
    assert_eq!(unsafe { (*first.0).data }, data);
    assert_eq!(count(&first), 3);

    evict();
    assert_eq!(count(&first), 2);
    assert_eq!(unsafe { (*second.0).data }, data);
    drop(second);
    assert_eq!(count(&first), 1);

    let mut handed_over = first.into_raw();
    assert_eq!(
        unsafe { libav.util.av_buffer_get_ref_count(handed_over) },
        1
    );
    unsafe { libav.util.av_buffer_unref(&mut handed_over) };
    assert!(handed_over.is_null());
}

#[test]
fn a_failed_open_evicts_the_device_it_attached() {
    let Some(_serial) = super::super::tests::lock() else {
        eprintln!("skipped: the FFmpeg libraries are not available or were loaded already");
        return;
    };
    let libav = super::super::libav();
    // A plain buffer stands in for a hardware device, under a type the tests never open.
    let kind = AV_HWDEVICE_TYPE_MEDIACODEC;
    let cached = unsafe { libav.util.av_buffer_alloc(16) };
    assert!(!cached.is_null());
    let cached_kind = |kind: AVHWDeviceType| {
        DEVICES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|(cached_kind, _)| *cached_kind == kind)
    };
    DEVICES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((kind, BufferRef(cached)));

    // Attach the device the way open_decoder does. A failed avcodec_open2 releases
    // the decoder's reference and nulls the field, so nothing is left to read there.
    let mut attached = shared_device(libav, kind)
        .expect("the cached device")
        .into_raw();
    unsafe { libav.util.av_buffer_unref(&mut attached) };
    assert!(attached.is_null());

    assert!(cached_kind(kind));
    evict_device_type(kind);
    assert!(!cached_kind(kind));
}
