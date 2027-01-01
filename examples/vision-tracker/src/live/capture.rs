//! Isolate blocking camera reads so shutdown can always release the device.
use crate::{components::camera::ReadFrame, messages::Image, worker::Device};
use anyhow::{ensure, Context, Result};
use nokhwa::{
    pixel_format::RgbFormat,
    utils::{CameraIndex, RequestedFormat, RequestedFormatType},
    Camera,
};
use std::{
    io::{Read, Write},
    process::{Command, Stdio},
    sync::mpsc,
    time::Duration,
};

pub fn source(check: bool) -> Result<()> {
    let (tx, rx) = mpsc::channel();
    nokhwa::nokhwa_initialize(move |allowed| {
        let _ = tx.send(allowed);
    });
    ensure!(
        rx.recv_timeout(Duration::from_secs(30)).context(
            "Camera permission timed out. Check the host application in Privacy & Security > Camera"
        )?,
        "Allow camera access in system privacy settings"
    );
    // AVFoundation rejects the first advertised rate on some Mac cameras.
    // Request the maximum supported rate at VGA resolution instead.
    let format = RequestedFormat::new::<RgbFormat>(RequestedFormatType::HighestResolution(
        nokhwa::utils::Resolution::new(640, 480),
    ));
    let mut camera = Camera::new(CameraIndex::Index(0), format).or_else(|_| {
        let fallback =
            RequestedFormat::new::<RgbFormat>(RequestedFormatType::AbsoluteHighestFrameRate);
        Camera::new(CameraIndex::Index(0), fallback)
    })?;
    camera.open_stream()?;
    let (stop, stopping) = mpsc::channel();
    if !check {
        std::thread::spawn(move || {
            let _ = std::io::stdin().read(&mut [0]);
            let _ = stop.send(());
        });
    }
    let mut output = std::io::stdout().lock();
    loop {
        let buffer = camera.frame()?;
        if stopping.try_recv().is_ok() {
            break;
        }
        let resolution = buffer.resolution();
        // Send the header before decoding. The reader timestamps it on arrival.
        if !check {
            output.write_all(&resolution.width().to_le_bytes())?;
            output.write_all(&resolution.height().to_le_bytes())?;
            output.flush()?;
        }
        let rgb = buffer.decode_image::<RgbFormat>()?;
        if check {
            eprintln!(
                "Camera delivered an RGB frame at {} x {}",
                rgb.width(),
                rgb.height()
            );
            break;
        }
        output.write_all(rgb.as_raw())?;
    }
    camera.stop_stream()?;
    Ok(())
}

pub fn open() -> Result<Device<ReadFrame>> {
    let mut child = Command::new(std::env::current_exe()?)
        .arg("--camera-source")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut pipe = child.stdout.take().context("missing camera pipe")?;
    let stop = move || {
        // EOF requests a clean stop. Bound the wait if the driver stalls in frame().
        drop(child.stdin.take());
        for _ in 0..20 {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = child.kill();
        let _ = child.wait();
    };
    let read = move |clock: &boomerang::prelude::ExecutionClock| {
        let mut header = [0; 8];
        pipe.read_exact(&mut header)
            .context("camera stopped delivering frames")?;
        let captured = clock.elapsed();
        let width = u32::from_le_bytes(header[..4].try_into()?);
        let height = u32::from_le_bytes(header[4..].try_into()?);
        ensure!(
            (1..=8192).contains(&width) && (1..=8192).contains(&height),
            "invalid camera resolution"
        );
        let mut rgb = vec![0; (width * height * 3) as usize];
        pipe.read_exact(&mut rgb)?;
        Ok((captured, Image { width, height, rgb }))
    };
    Ok(Device {
        operation: Box::new(read),
        stop: Box::new(stop),
    })
}
