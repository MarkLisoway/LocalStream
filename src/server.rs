use anyhow::{Context, Result, bail};
use ashpd::WindowIdentifier;
use ashpd::desktop::PersistMode;
use ashpd::desktop::screencast::{CursorMode, Screencast, SourceType};
use gstreamer::{self as gst, prelude::*};
use std::os::fd::IntoRawFd;
use std::sync::mpsc;
use std::time::Duration;

pub fn run(port: u16, bitrate: u32, encoder_choice: &str, cursor: bool) -> Result<()> {
    let (raw_fd, node_id) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(request_screencast(cursor))?;

    let encoder_name = pick_encoder(encoder_choice)?;
    println!("Using encoder: {encoder_name}");
    let encoder_segment = encoder_pipeline_segment(encoder_name, bitrate);

    // MPEG-TS over TCP: reliable on LAN, instant startup on client connect.
    let pipeline_desc = format!(
        "pipewiresrc fd={fd} path={node} do-timestamp=true keepalive-time=1000 \
         ! videorate drop-only=true \
         ! videoconvert chroma-mode=none dither=0 matrix-mode=output-only \
         ! video/x-raw,format=NV12 \
         ! queue max-size-buffers=3 max-size-bytes=0 max-size-time=0 leaky=downstream \
         ! {enc} \
         ! h264parse config-interval=1 \
         ! mpegtsmux alignment=7 \
         ! queue max-size-buffers=0 max-size-bytes=0 max-size-time=0 \
         ! tcpserversink name=sink host=0.0.0.0 port={port} \
                         recover-policy=keyframe sync-method=next-keyframe \
                         units-max=700000000 units-soft-max=500000000 \
                         sync=false",
        fd = raw_fd,
        node = node_id,
        enc = encoder_segment,
    );

    println!("Pipeline:\n  {pipeline_desc}\n");
    println!("Listening for viewers on tcp://0.0.0.0:{port}");

    let pipeline = gst::parse::launch(&pipeline_desc)
        .context("failed to construct gstreamer pipeline")?;

    pipeline.set_state(gst::State::Playing)?;
    wait_for_exit(&pipeline)?;
    pipeline.set_state(gst::State::Null)?;
    Ok(())
}

async fn request_screencast(cursor: bool) -> Result<(i32, u32)> {
    let proxy = Screencast::new()
        .await
        .context("connect to xdg-desktop-portal ScreenCast")?;
    let session = proxy
        .create_session()
        .await
        .context("create screencast session")?;

    let cursor_mode = if cursor {
        CursorMode::Embedded
    } else {
        CursorMode::Hidden
    };

    proxy
        .select_sources(
            &session,
            cursor_mode,
            SourceType::Monitor | SourceType::Window,
            false,
            None,
            PersistMode::DoNot,
        )
        .await
        .context("select sources")?;

    println!("Waiting for the portal dialog (pick a monitor or window) ...");
    let response = proxy
        .start(&session, &WindowIdentifier::default())
        .await
        .context("start screencast")?
        .response()
        .context("portal rejected or failed the request")?;

    let stream = response
        .streams()
        .first()
        .context("portal returned no streams")?;
    let node_id = stream.pipe_wire_node_id();

    let fd = proxy
        .open_pipe_wire_remote(&session)
        .await
        .context("open pipewire remote")?;

    // Transfer ownership to gstreamer; pipewiresrc closes the fd on dispose.
    Ok((fd.into_raw_fd(), node_id))
}

fn pick_encoder(choice: &str) -> Result<&'static str> {
    let candidates: &[&str] = match choice {
        "auto" => &["vah264lpenc", "vah264enc", "vaapih264enc", "nvh264enc", "x264enc"],
        "va" | "vaapi" => &["vah264lpenc", "vah264enc", "vaapih264enc"],
        "nvenc" | "nvidia" => &["nvh264enc"],
        "x264" | "software" => &["x264enc"],
        other => bail!("unknown encoder '{other}' (use auto|va|nvenc|x264)"),
    };
    for &name in candidates {
        if gst::ElementFactory::find(name).is_some() {
            return Ok(name);
        }
    }
    bail!(
        "no usable H.264 encoder found. Install one of: gst-plugin-va (vah264enc), \
         gst-plugins-ugly (x264enc)"
    )
}

fn encoder_pipeline_segment(name: &str, bitrate: u32) -> String {
    match name {
        // Modern VA-API (gst-plugin-va). Low-power variant uses the fixed-function
        // encoder on Intel; on AMD it falls back automatically.
        "vah264lpenc" | "vah264enc" => format!(
            "{name} bitrate={bitrate} rate-control=cbr key-int-max=60 target-usage=4 \
                    b-frames=0 ref-frames=1"
        ),
        // Legacy gstreamer-vaapi
        "vaapih264enc" => format!(
            "vaapih264enc bitrate={bitrate} rate-control=cbr keyframe-period=60 \
                          max-bframes=0 tune=low-power"
        ),
        // NVIDIA
        "nvh264enc" => format!(
            "nvh264enc bitrate={bitrate} rc-mode=cbr gop-size=60 preset=low-latency-hq \
                       zerolatency=true"
        ),
        // Software fallback
        "x264enc" => format!(
            "x264enc bitrate={bitrate} tune=zerolatency speed-preset=veryfast \
                     key-int-max=60 bframes=0 byte-stream=true"
        ),
        _ => unreachable!("unhandled encoder {name}"),
    }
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
