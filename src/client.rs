use anyhow::{Context, Result, bail};
use gstreamer::{self as gst, prelude::*};
use std::sync::mpsc;
use std::time::Duration;

pub fn run(host: &str, port: u16) -> Result<()> {
    let sink = pick_video_sink();
    println!("Using video sink: {sink}");

    // Pull MPEG-TS over TCP, demux, decode, show.
    // `sync=false` minimises display latency; we render frames as they arrive.
    let pipeline_desc = format!(
        "tcpclientsrc host={host} port={port} timeout=10 \
         ! queue max-size-buffers=0 max-size-bytes=0 max-size-time=0 \
         ! tsdemux \
         ! h264parse \
         ! {decoder} \
         ! videoconvert \
         ! {sink} name=sink sync=false"
        ,
        decoder = pick_h264_decoder(),
        sink = sink,
    );

    println!("Pipeline:\n  {pipeline_desc}\n");
    println!("Connecting to tcp://{host}:{port} (Ctrl+C to quit)");

    let pipeline = gst::parse::launch(&pipeline_desc)
        .context("failed to construct gstreamer pipeline")?;

    if let Some(s) = pipeline
        .dynamic_cast_ref::<gst::Pipeline>()
        .and_then(|p| p.by_name("sink"))
    {
        s.set_property("sync", false);
    }

    pipeline.set_state(gst::State::Playing)?;
    wait_for_exit(&pipeline)?;
    pipeline.set_state(gst::State::Null)?;
    Ok(())
}

fn pick_h264_decoder() -> &'static str {
    // Prefer hardware decoders, fall back to libav software decode.
    for candidate in [
        "d3d11h264dec", // Windows hardware decode
        "nvh264dec",
        "vah264dec",
        "vaapih264dec",
        "avdec_h264",
    ] {
        if gst::ElementFactory::find(candidate).is_some() {
            return candidate;
        }
    }
    "avdec_h264"
}

fn pick_video_sink() -> &'static str {
    for candidate in [
        "d3d11videosink", // Windows
        "glimagesink",    // GL (Linux/Mac/Windows)
        "autovideosink",  // Last resort
    ] {
        if gst::ElementFactory::find(candidate).is_some() {
            return candidate;
        }
    }
    "autovideosink"
}

fn wait_for_exit(pipeline: &gst::Element) -> Result<()> {
    let bus = pipeline.bus().context("pipeline has no bus")?;
    let (tx, rx) = mpsc::channel::<()>();
    let tx_ctrlc = tx.clone();
    ctrlc::set_handler(move || {
        let _ = tx_ctrlc.send(());
    })
    .ok();

    loop {
        if rx.try_recv().is_ok() {
            println!("\nstopping ...");
            return Ok(());
        }
        if let Some(msg) = bus.timed_pop(gst::ClockTime::from_mseconds(100)) {
            use gst::MessageView;
            match msg.view() {
                MessageView::Error(err) => {
                    bail!(
                        "pipeline error from {:?}: {} ({:?})",
                        err.src().map(|s| s.path_string()),
                        err.error(),
                        err.debug()
                    );
                }
                MessageView::Warning(w) => {
                    eprintln!("warning: {}: {:?}", w.error(), w.debug());
                }
                MessageView::Eos(_) => {
                    println!("end of stream");
                    return Ok(());
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}
