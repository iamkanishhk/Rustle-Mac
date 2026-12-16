//! H.264 decoded by the graphics card: Media Foundation on Direct3D 11 on Windows,
//! VideoToolbox on macOS. Anything that fails here leaves the video to the software decoder.

use anyhow::Result;

/// A decoded picture: NV12 (a plane of light, then one of colour pairs), `stride` bytes a row.
pub struct Picture<'a> {
    pub y: &'a [u8],
    pub uv: &'a [u8],
    pub stride: usize,
    pub width: usize,
    pub height: usize,
}

/// Takes each picture as it comes out: when it shows, and its pixels if it was wanted.
pub type Take<'a> = dyn FnMut(f64, Option<Picture>) + 'a;

pub struct Decoder {
    inner: os::Decoder,
}

impl Decoder {
    pub fn new(width: u32, height: u32) -> Result<Self> {
        Ok(Self { inner: os::Decoder::new(width, height)? })
    }

    /// Forget what's inside, to go on from somewhere else.
    pub fn reset(&mut self) -> Result<()> {
        self.inner.reset()
    }

    /// Take in one access unit (start codes between its NAL units) and hand `take` the
    /// pictures that are ready, in the order they show. Those from before `from` aren't
    /// brought back from the card.
    pub fn decode(&mut self, data: &[u8], pts: f64, from: f64, take: &mut Take) -> Result<()> {
        self.inner.decode(data, pts, from, take)
    }
}

#[cfg(windows)]
mod os {
    use std::mem::ManuallyDrop;

    use anyhow::{Context, Result, bail};
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1};
    use windows::Win32::Graphics::Direct3D10::ID3D10Multithread;
    use windows::Win32::Graphics::Direct3D11::{D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device};
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
    use windows::core::Interface;

    use super::{Picture, Take};

    /// COM for this thread, let go of after everything made with it.
    struct Com;

    impl Drop for Com {
        fn drop(&mut self) {
            // SAFETY: pairs with the successful CoInitializeEx that made this.
            unsafe { CoUninitialize() }
        }
    }

    /// Fields drop in this order: the transform before the device it draws on, COM last.
    pub struct Decoder {
        transform: IMFTransform,
        _manager: IMFDXGIDeviceManager,
        _device: ID3D11Device,
        _com: Com,
        /// The picture as the decoder stores it, and the part of it to show.
        coded: (usize, usize),
        shown: (usize, usize),
        copy: Vec<u8>,
    }

    /// Sample times are in 100 ns.
    const SECOND: f64 = 10_000_000.0;

    fn video_type(subtype: &windows::core::GUID, width: u32, height: u32) -> Result<IMFMediaType> {
        // SAFETY: plain calls on a type just made.
        unsafe {
            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
            t.SetUINT64(&MF_MT_FRAME_SIZE, (u64::from(width) << 32) | u64::from(height))?;
            Ok(t)
        }
    }

    impl Decoder {
        pub fn new(width: u32, height: u32) -> Result<Self> {
            // SAFETY: COM and Media Foundation are started before anything is made with them,
            // and every pointer handed in lives past its call.
            unsafe {
                CoInitializeEx(None, COINIT_MULTITHREADED).ok().context("COM")?;
                let com = Com;
                MFStartup(MF_VERSION, MFSTARTUP_LITE).context("Media Foundation")?;
                let mut device = None;
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    None,
                )
                .context("a Direct3D device for video")?;
                let device: ID3D11Device = device.context("no device")?;
                // The decoder works it from its own threads.
                let _ = device.cast::<ID3D10Multithread>()?.SetMultithreadProtected(true);
                let (mut token, mut manager) = (0, None);
                MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
                let manager: IMFDXGIDeviceManager = manager.context("no device manager")?;
                manager.ResetDevice(&device, token)?;
                let transform: IMFTransform = CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER).context("Windows' H.264 decoder")?;
                if transform.GetAttributes()?.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) == 0 {
                    bail!("the decoder can't use Direct3D 11");
                }
                transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize).context("handing the decoder the device")?;
                transform.SetInputType(0, &video_type(&MFVideoFormat_H264, width, height)?, 0).context("H.264 in")?;
                let mut this = Self { transform, _manager: manager, _device: device, _com: com, coded: (0, 0), shown: (0, 0), copy: Vec::new() };
                this.choose_output()?;
                // Without a picture buffer of the decoder's own, it isn't decoding on the card.
                let flags = this.transform.GetOutputStreamInfo(0)?.dwFlags;
                if flags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 == 0 {
                    bail!("the card doesn't decode this");
                }
                this.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
                this.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
                Ok(this)
            }
        }

        /// NV12 out, and the size it comes at.
        fn choose_output(&mut self) -> Result<()> {
            // SAFETY: types the transform offers, and a blob read into a buffer of its size.
            unsafe {
                for i in 0.. {
                    let t = self.transform.GetOutputAvailableType(0, i).context("no NV12 out")?;
                    if t.GetGUID(&MF_MT_SUBTYPE)? != MFVideoFormat_NV12 {
                        continue;
                    }
                    self.transform.SetOutputType(0, &t, 0)?;
                    let size = t.GetUINT64(&MF_MT_FRAME_SIZE)?;
                    self.coded = ((size >> 32) as usize, size as u32 as usize);
                    // An MFVideoArea: two offsets, then the width and height shown.
                    let mut area = [0u8; 16];
                    self.shown = match t.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut area, None) {
                        Ok(()) => {
                            let n = |at: usize| i32::from_le_bytes([area[at], area[at + 1], area[at + 2], area[at + 3]]).max(0) as usize;
                            (n(8).min(self.coded.0), n(12).min(self.coded.1))
                        }
                        Err(_) => self.coded,
                    };
                    return Ok(());
                }
            }
            unreachable!("the loop ends by returning")
        }

        pub fn reset(&mut self) -> Result<()> {
            // SAFETY: a message with no parameter.
            unsafe { self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0)? };
            Ok(())
        }

        pub fn decode(&mut self, data: &[u8], pts: f64, from: f64, take: &mut Take) -> Result<()> {
            // SAFETY: the buffer is locked while written, for no more than its size.
            unsafe {
                let buffer = MFCreateMemoryBuffer(data.len() as u32)?;
                let mut at = std::ptr::null_mut();
                buffer.Lock(&mut at, None, None)?;
                std::ptr::copy_nonoverlapping(data.as_ptr(), at, data.len());
                buffer.Unlock()?;
                buffer.SetCurrentLength(data.len() as u32)?;
                let sample = MFCreateSample()?;
                sample.AddBuffer(&buffer)?;
                sample.SetSampleTime((pts * SECOND) as i64)?;
                // Full: take pictures out first.
                for _ in 0..4 {
                    match self.transform.ProcessInput(0, &sample, 0) {
                        Ok(()) => return self.drain(from, take),
                        Err(e) if e.code() == MF_E_NOTACCEPTING => self.drain(from, take)?,
                        Err(e) => return Err(e.into()),
                    }
                }
            }
            bail!("the decoder stopped taking video")
        }

        fn drain(&mut self, from: f64, take: &mut Take) -> Result<()> {
            // More than a decoder ever holds: a guard against asking for ever.
            for _ in 0..64 {
                let mut buffers = [MFT_OUTPUT_DATA_BUFFER::default()];
                let mut status = 0;
                // SAFETY: the transform provides the sample; it and any events are taken out of
                // the struct, so each is released once.
                let (result, sample) = unsafe {
                    let result = self.transform.ProcessOutput(0, &mut buffers, &mut status);
                    let sample = ManuallyDrop::take(&mut buffers[0].pSample);
                    drop(ManuallyDrop::take(&mut buffers[0].pEvents));
                    (result, sample)
                };
                match result {
                    Ok(()) => {
                        let sample = sample.context("no picture")?;
                        // SAFETY: a plain read of the sample's time.
                        let pts = unsafe { sample.GetSampleTime()? } as f64 / SECOND;
                        // Done with the sample before the next is asked for.
                        if pts < from {
                            take(pts, None);
                        } else {
                            take(pts, Some(self.picture(&sample)?));
                        }
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => self.choose_output()?,
                    Err(e) => return Err(e.into()),
                }
            }
            Ok(())
        }

        /// The pixels of `sample`, brought back from the card.
        fn picture(&mut self, sample: &IMFSample) -> Result<Picture<'_>> {
            let (cw, ch) = self.coded;
            // SAFETY: ContiguousCopyTo writes no more than the slice holds.
            unsafe {
                let buffer: IMF2DBuffer = sample.GetBufferByIndex(0)?.cast()?;
                let len = buffer.GetContiguousLength()? as usize;
                if len < cw * ch * 3 / 2 {
                    bail!("a short picture ({len} bytes for {cw}x{ch})");
                }
                self.copy.resize(len, 0);
                buffer.ContiguousCopyTo(&mut self.copy)?;
            }
            let (y, uv) = self.copy.split_at(cw * ch);
            Ok(Picture { y, uv, stride: cw, width: self.shown.0, height: self.shown.1 })
        }
    }
}

#[cfg(target_os = "macos")]
mod os {
    use std::cmp::Ordering;
    use std::collections::BinaryHeap;
    use std::ffi::c_void;

    use anyhow::{Result, bail};

    use super::{Picture, Take};

    type CFAllocatorRef = *const c_void;
    type CFDictionaryRef = *const c_void;
    type CFNumberRef = *const c_void;
    type CFStringRef = *const c_void;
    type CMFormatDescriptionRef = *const c_void;
    type CMBlockBufferRef = *const c_void;
    type CMSampleBufferRef = *const c_void;
    type VTDecompressionSessionRef = *mut c_void;
    type CVImageBufferRef = *mut c_void;

    const K_CF_NUMBER_SINT32_TYPE: isize = 3;
    const K_CV_PIXEL_FORMAT_NV12: i32 = i32::from_be_bytes(*b"420v");
    const K_CV_PIXEL_BUFFER_LOCK_READ_ONLY: u64 = 1;
    const TIMESCALE: i32 = 90_000;
    const REORDER_DEPTH: usize = 3;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CMTime {
        value: i64,
        timescale: i32,
        flags: u32,
        epoch: i64,
    }

    #[repr(C)]
    struct CMSampleTimingInfo {
        duration: CMTime,
        presentation_time_stamp: CMTime,
        decode_time_stamp: CMTime,
    }

    #[repr(C)]
    struct VTDecompressionOutputCallbackRecord {
        callback: unsafe extern "C" fn(*mut c_void, *mut c_void, i32, u32, CVImageBufferRef, CMTime, CMTime),
        refcon: *mut c_void,
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFAllocatorDefault: CFAllocatorRef;
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;
        fn CFDictionaryCreate(allocator: CFAllocatorRef, keys: *const *const c_void, values: *const *const c_void, num_values: isize, key_cb: *const c_void, val_cb: *const c_void) -> CFDictionaryRef;
        fn CFNumberCreate(allocator: CFAllocatorRef, the_type: isize, value_ptr: *const c_void) -> CFNumberRef;
        fn CFRelease(cf: *const c_void);
    }

    #[link(name = "CoreVideo", kind = "framework")]
    unsafe extern "C" {
        static kCVPixelBufferPixelFormatTypeKey: CFStringRef;
        fn CVPixelBufferLockBaseAddress(pixel_buffer: CVImageBufferRef, unlock_flags: u64) -> i32;
        fn CVPixelBufferUnlockBaseAddress(pixel_buffer: CVImageBufferRef, unlock_flags: u64) -> i32;
        fn CVPixelBufferGetWidth(pixel_buffer: CVImageBufferRef) -> usize;
        fn CVPixelBufferGetHeight(pixel_buffer: CVImageBufferRef) -> usize;
        fn CVPixelBufferGetPlaneCount(pixel_buffer: CVImageBufferRef) -> usize;
        fn CVPixelBufferGetBytesPerRowOfPlane(pixel_buffer: CVImageBufferRef, plane_index: usize) -> usize;
        fn CVPixelBufferGetBaseAddressOfPlane(pixel_buffer: CVImageBufferRef, plane_index: usize) -> *const u8;
    }

    #[link(name = "CoreMedia", kind = "framework")]
    unsafe extern "C" {
        static kCMTimeInvalid: CMTime;
        fn CMTimeMake(value: i64, timescale: i32) -> CMTime;
        fn CMTimeGetSeconds(time: CMTime) -> f64;
        fn CMVideoFormatDescriptionCreateFromH264ParameterSets(
            allocator: CFAllocatorRef,
            parameter_set_count: usize,
            parameter_set_pointers: *const *const u8,
            parameter_set_sizes: *const usize,
            nal_unit_header_length: i32,
            format_description_out: *mut CMFormatDescriptionRef,
        ) -> i32;
        fn CMBlockBufferCreateWithMemoryBlock(
            structure_allocator: CFAllocatorRef,
            memory_block: *mut c_void,
            block_length: usize,
            block_allocator: CFAllocatorRef,
            custom_block_source: *const c_void,
            offset_to_data: usize,
            data_length: usize,
            flags: u32,
            block_buffer_out: *mut CMBlockBufferRef,
        ) -> i32;
        fn CMBlockBufferReplaceDataBytes(source_bytes: *const c_void, destination_buffer: CMBlockBufferRef, offset_into_destination: usize, data_length: usize) -> i32;
        fn CMSampleBufferCreateReady(
            allocator: CFAllocatorRef,
            data_buffer: CMBlockBufferRef,
            format_description: CMFormatDescriptionRef,
            num_samples: isize,
            num_sample_timing_entries: isize,
            sample_timing_array: *const CMSampleTimingInfo,
            num_sample_size_entries: isize,
            sample_size_array: *const usize,
            sample_buffer_out: *mut CMSampleBufferRef,
        ) -> i32;
    }

    #[link(name = "VideoToolbox", kind = "framework")]
    unsafe extern "C" {
        fn VTDecompressionSessionCreate(
            allocator: CFAllocatorRef,
            video_format_description: CMFormatDescriptionRef,
            video_decoder_specification: CFDictionaryRef,
            destination_image_buffer_attributes: CFDictionaryRef,
            output_callback: *const VTDecompressionOutputCallbackRecord,
            decompression_session_out: *mut VTDecompressionSessionRef,
        ) -> i32;
        fn VTDecompressionSessionDecodeFrame(
            session: VTDecompressionSessionRef,
            sample_buffer: CMSampleBufferRef,
            decode_flags: u32,
            source_frame_refcon: *mut c_void,
            info_flags_out: *mut u32,
        ) -> i32;
        fn VTDecompressionSessionWaitForAsynchronousFrames(session: VTDecompressionSessionRef) -> i32;
        fn VTDecompressionSessionInvalidate(session: VTDecompressionSessionRef);
    }

    struct Frame {
        pts: f64,
        y: Vec<u8>,
        uv: Vec<u8>,
        width: usize,
        height: usize,
    }

    impl PartialEq for Frame {
        fn eq(&self, other: &Self) -> bool {
            self.pts == other.pts
        }
    }
    impl Eq for Frame {}
    impl PartialOrd for Frame {
        fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
            Some(self.cmp(other))
        }
    }
    impl Ord for Frame {
        fn cmp(&self, other: &Self) -> Ordering {
            other.pts.total_cmp(&self.pts)
        }
    }

    struct CallbackState {
        frames: Vec<Frame>,
        from: f64,
    }

    unsafe extern "C" fn on_frame(
        decompression_output_refcon: *mut c_void,
        _source_frame_refcon: *mut c_void,
        status: i32,
        _info_flags: u32,
        image_buffer: CVImageBufferRef,
        presentation_time_stamp: CMTime,
        _presentation_duration: CMTime,
    ) {
        if status != 0 || image_buffer.is_null() || decompression_output_refcon.is_null() {
            return;
        }
        unsafe {
            let state = &mut *(decompression_output_refcon as *mut CallbackState);
            let pts = CMTimeGetSeconds(presentation_time_stamp);
            if !pts.is_finite() {
                return;
            }
            if pts < state.from {
                state.frames.push(Frame { pts, y: Vec::new(), uv: Vec::new(), width: 0, height: 0 });
                return;
            }
            if CVPixelBufferLockBaseAddress(image_buffer, K_CV_PIXEL_BUFFER_LOCK_READ_ONLY) != 0 {
                return;
            }
            if CVPixelBufferGetPlaneCount(image_buffer) >= 2 {
                let width = CVPixelBufferGetWidth(image_buffer);
                let height = CVPixelBufferGetHeight(image_buffer);
                let y_stride = CVPixelBufferGetBytesPerRowOfPlane(image_buffer, 0);
                let uv_stride = CVPixelBufferGetBytesPerRowOfPlane(image_buffer, 1);
                let y_ptr = CVPixelBufferGetBaseAddressOfPlane(image_buffer, 0);
                let uv_ptr = CVPixelBufferGetBaseAddressOfPlane(image_buffer, 1);
                if !y_ptr.is_null() && !uv_ptr.is_null() && width > 0 && height > 0 {
                    let mut y = Vec::with_capacity(width * height);
                    for row in 0..height {
                        y.extend_from_slice(std::slice::from_raw_parts(y_ptr.add(row * y_stride), width));
                    }
                    let uv_rows = height.div_ceil(2);
                    let uv_row_bytes = width.div_ceil(2) * 2;
                    let mut uv = Vec::with_capacity(uv_row_bytes * uv_rows);
                    for row in 0..uv_rows {
                        uv.extend_from_slice(std::slice::from_raw_parts(uv_ptr.add(row * uv_stride), uv_row_bytes));
                    }
                    state.frames.push(Frame { pts, y, uv, width, height });
                }
            }
            let _ = CVPixelBufferUnlockBaseAddress(image_buffer, K_CV_PIXEL_BUFFER_LOCK_READ_ONLY);
        }
    }

    pub struct Decoder {
        session: VTDecompressionSessionRef,
        format: CMFormatDescriptionRef,
        cb_state: Box<CallbackState>,
        reorder: BinaryHeap<Frame>,
    }

    // SAFETY: only accessed from the dedicated video decoder thread (`video.rs`).
    unsafe impl Send for Decoder {}

    impl Decoder {
        pub fn new(_width: u32, _height: u32) -> Result<Self> {
            Ok(Self {
                session: std::ptr::null_mut(),
                format: std::ptr::null(),
                cb_state: Box::new(CallbackState { frames: Vec::new(), from: f64::NEG_INFINITY }),
                reorder: BinaryHeap::new(),
            })
        }

        fn ensure_session(&mut self, sps: &[&[u8]], pps: &[&[u8]]) -> Result<()> {
            if !self.session.is_null() || sps.is_empty() || pps.is_empty() {
                return Ok(());
            }
            let mut ptrs = Vec::with_capacity(sps.len() + pps.len());
            let mut sizes = Vec::with_capacity(sps.len() + pps.len());
            for n in sps.iter().chain(pps.iter()) {
                ptrs.push(n.as_ptr());
                sizes.push(n.len());
            }
            unsafe {
                let mut format: CMFormatDescriptionRef = std::ptr::null();
                let st = CMVideoFormatDescriptionCreateFromH264ParameterSets(
                    kCFAllocatorDefault,
                    ptrs.len(),
                    ptrs.as_ptr(),
                    sizes.as_ptr(),
                    4,
                    &mut format,
                );
                if st != 0 || format.is_null() {
                    bail!("VideoToolbox format description failed ({st})");
                }
                let nv12 = K_CV_PIXEL_FORMAT_NV12;
                let fmt_num = CFNumberCreate(kCFAllocatorDefault, K_CF_NUMBER_SINT32_TYPE, (&raw const nv12).cast());
                let keys = [kCVPixelBufferPixelFormatTypeKey.cast::<c_void>()];
                let vals = [fmt_num.cast::<c_void>()];
                let attrs = CFDictionaryCreate(
                    kCFAllocatorDefault,
                    keys.as_ptr(),
                    vals.as_ptr(),
                    1,
                    &raw const kCFTypeDictionaryKeyCallBacks,
                    &raw const kCFTypeDictionaryValueCallBacks,
                );
                if !fmt_num.is_null() {
                    CFRelease(fmt_num);
                }
                let record = VTDecompressionOutputCallbackRecord {
                    callback: on_frame,
                    refcon: (&raw mut *self.cb_state).cast(),
                };
                let mut session: VTDecompressionSessionRef = std::ptr::null_mut();
                let st = VTDecompressionSessionCreate(kCFAllocatorDefault, format, std::ptr::null(), attrs, &record, &mut session);
                if !attrs.is_null() {
                    CFRelease(attrs);
                }
                if st != 0 || session.is_null() {
                    CFRelease(format);
                    bail!("VideoToolbox session failed ({st})");
                }
                self.format = format;
                self.session = session;
            }
            Ok(())
        }

        pub fn reset(&mut self) -> Result<()> {
            if !self.session.is_null() {
                unsafe {
                    let _ = VTDecompressionSessionWaitForAsynchronousFrames(self.session);
                }
            }
            self.cb_state.frames.clear();
            self.reorder.clear();
            Ok(())
        }

        pub fn decode(&mut self, data: &[u8], pts: f64, from: f64, take: &mut Take) -> Result<()> {
            let mut sps = Vec::new();
            let mut pps = Vec::new();
            let mut avcc = Vec::with_capacity(data.len());
            for nal in split_annex_b(data) {
                if nal.is_empty() {
                    continue;
                }
                match nal[0] & 0x1f {
                    7 => sps.push(nal),
                    8 => pps.push(nal),
                    _ => {
                        avcc.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                        avcc.extend_from_slice(nal);
                    }
                }
            }
            self.ensure_session(&sps, &pps)?;
            if self.session.is_null() || avcc.is_empty() {
                return Ok(());
            }
            self.cb_state.from = from;
            unsafe {
                let mut block: CMBlockBufferRef = std::ptr::null();
                let st = CMBlockBufferCreateWithMemoryBlock(
                    kCFAllocatorDefault,
                    std::ptr::null_mut(),
                    avcc.len(),
                    kCFAllocatorDefault,
                    std::ptr::null(),
                    0,
                    avcc.len(),
                    0,
                    &mut block,
                );
                if st != 0 || block.is_null() {
                    bail!("CMBlockBuffer failed ({st})");
                }
                let st = CMBlockBufferReplaceDataBytes(avcc.as_ptr().cast(), block, 0, avcc.len());
                if st != 0 {
                    CFRelease(block);
                    bail!("CMBlockBufferReplaceDataBytes failed ({st})");
                }
                let timing = CMSampleTimingInfo {
                    duration: kCMTimeInvalid,
                    presentation_time_stamp: CMTimeMake((pts * f64::from(TIMESCALE)).round() as i64, TIMESCALE),
                    decode_time_stamp: kCMTimeInvalid,
                };
                let sample_size = avcc.len();
                let mut sample: CMSampleBufferRef = std::ptr::null();
                let st = CMSampleBufferCreateReady(kCFAllocatorDefault, block, self.format, 1, 1, &timing, 1, &sample_size, &mut sample);
                CFRelease(block);
                if st != 0 || sample.is_null() {
                    bail!("CMSampleBuffer failed ({st})");
                }
                let mut info_flags = 0u32;
                let st = VTDecompressionSessionDecodeFrame(self.session, sample, 0, std::ptr::null_mut(), &mut info_flags);
                CFRelease(sample);
                if st != 0 {
                    bail!("VideoToolbox decode failed ({st})");
                }
            }
            for f in self.cb_state.frames.drain(..) {
                self.reorder.push(f);
            }
            while self.reorder.len() > REORDER_DEPTH {
                if let Some(f) = self.reorder.pop() {
                    if f.width == 0 {
                        take(f.pts, None);
                    } else {
                        take(f.pts, Some(Picture { y: &f.y, uv: &f.uv, stride: f.width, width: f.width, height: f.height }));
                    }
                }
            }
            Ok(())
        }
    }

    impl Drop for Decoder {
        fn drop(&mut self) {
            unsafe {
                if !self.session.is_null() {
                    let _ = VTDecompressionSessionWaitForAsynchronousFrames(self.session);
                    VTDecompressionSessionInvalidate(self.session);
                    CFRelease(self.session);
                }
                if !self.format.is_null() {
                    CFRelease(self.format);
                }
            }
        }
    }

    fn split_annex_b(data: &[u8]) -> Vec<&[u8]> {
        let mut out = Vec::new();
        let mut i = 0;
        let mut start = None;
        while i + 2 < data.len() {
            let sc = if i + 3 < data.len() && data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 0 && data[i + 3] == 1 {
                4
            } else if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
                3
            } else {
                i += 1;
                continue;
            };
            if let Some(s) = start {
                out.push(&data[s..i]);
            }
            i += sc;
            start = Some(i);
        }
        if let Some(s) = start && s <= data.len() {
            out.push(&data[s..]);
        }
        out
    }
}
