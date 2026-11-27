// SPDX-License-Identifier: AGPL-3.0-or-later
//! A Remote Play stream: control session, Takion connect, BIG (launch spec + our ECDH key) →
//! BANG (theirs) → GKCrypt both ways → STREAMINFO → ack + controller connected → AV packets,
//! with a heartbeat every second and a congestion report every 200 ms. Behaviour follows chiaki-ng.

use std::net::ToSocketAddrs;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use base64::Engine as _;

use crate::crypto::{Ecdh, GkCrypt};
use crate::proto::{self, Message};
use crate::session::Ctrl;
use crate::takion::{AvPacket, Event, Takion, DATA_TYPE_PROTOBUF};

pub const STREAM_PORT: u16 = 9296;
pub const TAKION_VERSION_PS5: u32 = 12;

#[derive(Debug, Clone)]
pub struct StreamConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub hevc: bool,
    pub hdr: bool,
}

impl Default for StreamConfig {
    fn default() -> Self {
        StreamConfig { width: 1280, height: 720, fps: 60, bitrate_kbps: 10000, hevc: true, hdr: false }
    }
}

/// The JSON launch spec the console reads from BIG (before encryption; NUL added by the caller).
pub fn launch_spec(c: &StreamConfig, handshake_key: &[u8; 16], mtu: u32) -> String {
    let hk = base64::engine::general_purpose::STANDARD.encode(handshake_key);
    format!(
        concat!(
            "{{\"sessionId\":\"sessionId4321\",\"streamResolutions\":[{{\"resolution\":{{\"width\":{w},\"height\":{h}}},",
            "\"maxFps\":{fps},\"score\":10}}],\"network\":{{\"bwKbpsSent\":{bw},\"bwLoss\":0.001000,\"mtu\":{mtu},\"rtt\":1,",
            "\"ports\":[53,2053]}},\"slotId\":1,\"appSpecification\":{{\"minFps\":30,\"minBandwidth\":0,\"extTitleId\":\"ps3\",",
            "\"version\":1,\"timeLimit\":1,\"startTimeout\":100,\"afkTimeout\":100,\"afkTimeoutDisconnect\":100}},\"konan\":{{",
            "\"ps3AccessToken\":\"accessToken\",\"ps3RefreshToken\":\"refreshToken\"}},\"requestGameSpecification\":{{",
            "\"model\":\"bravia_tv\",\"platform\":\"android\",\"audioChannels\":\"5.1\",\"language\":\"sp\",\"acceptButton\":\"X\",",
            "\"connectedControllers\":[\"xinput\",\"ds3\",\"ds4\"],\"yuvCoefficient\":\"bt601\",\"videoEncoderProfile\":\"hw4.1\",",
            "\"audioEncoderProfile\":\"audio1\",\"adaptiveStreamMode\": \"resize\"}},\"userProfile\":{{\"onlineId\":\"psnId\",",
            "\"npId\":\"npId\",\"region\":\"US\",\"languagesUsed\":[\"en\",\"jp\"]}},\"videoCodec\":\"{codec}\",",
            "\"dynamicRange\":\"{range}\",\"handshakeKey\":\"{hk}\"}}"
        ),
        w = c.width,
        h = c.height,
        fps = c.fps,
        bw = c.bitrate_kbps,
        mtu = mtu,
        codec = if c.hevc { "hevc" } else { "avc" },
        range = if c.hdr { "HDR" } else { "SDR" },
        hk = hk,
    )
}

/// What we send right after STREAMINFO, as (channel, message).
pub fn after_streaminfo() -> Vec<(u16, Vec<u8>)> {
    vec![(9, proto::bare(proto::kind::STREAMINFOACK)), (1, proto::controller_connection(false))]
}

/// The console's answer to our stream request.
pub struct Started {
    pub resolutions: Vec<(u32, u32, Vec<u8>)>,
    pub audio_header: Vec<u8>,
}

/// A running stream. `poll` gives AV packets and handles the rest.
pub struct Stream {
    pub ctrl: Ctrl,
    pub takion: Takion,
    pub started: Started,
    last_heartbeat: Instant,
    last_congestion: Instant,
    received: u16,
    lost: u16,
    pub ended: Option<String>,
    feedback: crate::feedback::FeedbackSender,
    state_seq: u16,
    history_seq: u16,
}

impl Stream {
    /// Open the control session, connect Takion and run the handshake up to STREAMINFO.
    pub fn open(host: &str, regist_key: &[u8; 16], rp_key: &[u8; 16], cfg: &StreamConfig) -> Result<Stream> {
        let ctrl = Ctrl::connect(host, regist_key, rp_key)?;
        ctrl.wait_session_id(Duration::from_secs(15));
        let (session_key, _how) = ctrl.session_key();
        let bare = host.split(':').next().unwrap_or(host);
        let addr = (bare, STREAM_PORT).to_socket_addrs()?.next().ok_or_else(|| anyhow!("no address for {bare}"))?;
        let mut takion = Takion::connect(addr)?;

        let handshake_key: [u8; 16] = rand::random();
        let ecdh = Ecdh::new();
        let (pub_key, sig) = ecdh.public_key_and_sig(&handshake_key);
        let mut spec = launch_spec(cfg, &handshake_key, takion.mtu).into_bytes();
        spec.push(0);
        let spec_b64 = base64::engine::general_purpose::STANDARD.encode(ctrl.encrypt_launch_spec(&spec));
        takion.send_message(1, &proto::big(&proto::Big { client_version: TAKION_VERSION_PS5, session_key: &session_key, launch_spec_b64: &spec_b64, ecdh_pub_key: &pub_key, ecdh_sig: &sig }))?;

        let deadline = Instant::now() + Duration::from_secs(15);
        let mut have_bang = false;
        let mut early_info: Option<Vec<u8>> = None;
        let started = loop {
            if Instant::now() > deadline {
                bail!(if have_bang { "the console never sent STREAMINFO" } else { "the console never answered BIG with BANG" });
            }
            if have_bang {
                if let Some(buf) = early_info.take() {
                    if let Message::StreamInfo(si) = proto::decode(&buf)? {
                        break Started { resolutions: si.resolutions.into_iter().map(|r| (r.width, r.height, r.video_header)).collect(), audio_header: si.audio_header };
                    }
                }
            }
            let Some(Event::Data(DATA_TYPE_PROTOBUF, buf)) = takion.poll(Duration::from_millis(200))? else { continue };
            match proto::decode(&buf)? {
                Message::Bang(b) if !have_bang => {
                    if !b.version_accepted {
                        bail!("the console did not accept Takion version {TAKION_VERSION_PS5}");
                    }
                    if !b.encrypted_key_accepted {
                        bail!("the console did not accept our launch spec (wrong RP key?)");
                    }
                    let secret = ecdh.derive(&b.ecdh_pub_key, &b.ecdh_sig, &handshake_key)?;
                    takion.gk_local = Some(GkCrypt::new(2, &handshake_key, &secret));
                    takion.gk_remote = Some(GkCrypt::new(3, &handshake_key, &secret));
                    have_bang = true;
                }
                Message::StreamInfo(si) if have_bang => {
                    break Started { resolutions: si.resolutions.into_iter().map(|r| (r.width, r.height, r.video_header)).collect(), audio_header: si.audio_header };
                }
                Message::StreamInfo(_) => early_info = Some(buf),
                Message::Disconnect(r) => bail!("the console ended the stream: {r}"),
                _ => {}
            }
        };
        for (ch, m) in after_streaminfo() {
            takion.send_message(ch, &m)?;
        }
        Ok(Stream { ctrl, takion, started, last_heartbeat: Instant::now(), last_congestion: Instant::now(), received: 0, lost: 0, ended: None, feedback: Default::default(), state_seq: 0, history_seq: 0 })
    }

    /// The next AV packet (None on timeout), keeping the heartbeat and congestion reports going.
    pub fn poll(&mut self, timeout: Duration) -> Result<Option<AvPacket>> {
        if self.last_heartbeat.elapsed() >= Duration::from_secs(1) {
            self.takion.send_message(1, &proto::bare(proto::kind::HEARTBEAT))?;
            self.last_heartbeat = Instant::now();
        }
        if self.last_congestion.elapsed() >= Duration::from_millis(200) {
            self.takion.send_congestion(self.received, self.lost)?;
            self.received = 0;
            self.lost = 0;
            self.last_congestion = Instant::now();
        }
        for p in self.feedback.tick(Instant::now()) {
            match p {
                crate::feedback::Packet::State(b) => {
                    self.takion.send_feedback(crate::takion::PACKET_FEEDBACK_STATE, self.state_seq, 1, &b)?;
                    self.state_seq = self.state_seq.wrapping_add(1);
                }
                crate::feedback::Packet::History(n, b, repeat) => {
                    // A repeat keeps the sequence number of the packet it repeats: the console reads a
                    // new number as new events, and would press the buttons again.
                    let seq = if repeat { self.history_seq.wrapping_sub(1) } else { self.history_seq };
                    self.takion.send_feedback(crate::takion::PACKET_FEEDBACK_HISTORY, seq, n, &b)?;
                    if !repeat {
                        self.history_seq = self.history_seq.wrapping_add(1);
                    }
                }
            }
        }
        match self.takion.poll(timeout)? {
            Some(Event::Av(av)) => {
                self.received = self.received.saturating_add(1);
                Ok(Some(av))
            }
            Some(Event::Data(DATA_TYPE_PROTOBUF, buf)) => {
                if let Ok(Message::Disconnect(r)) = proto::decode(&buf) {
                    self.ended = Some(r);
                }
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    /// The pad state the console should see from now on.
    pub fn set_pad(&mut self, s: crate::feedback::PadState) {
        self.feedback.set(s);
    }

    /// Ask the console for a keyframe.
    pub fn request_keyframe(&mut self) -> Result<()> {
        self.takion.send_message(1, &proto::bare(proto::kind::IDRREQUEST))
    }

    /// Count lost packets for the next congestion report.
    pub fn note_lost(&mut self, n: u16) {
        self.lost = self.lost.saturating_add(n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_spec_is_json_with_our_values() {
        let c = StreamConfig { width: 1920, height: 1080, fps: 60, bitrate_kbps: 15000, hevc: true, hdr: false };
        let s = launch_spec(&c, &[1u8; 16], 1454);
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["streamResolutions"][0]["resolution"]["width"], 1920);
        assert_eq!(v["streamResolutions"][0]["maxFps"], 60);
        assert_eq!(v["network"]["mtu"], 1454);
        assert_eq!(v["network"]["bwKbpsSent"], 15000);
        assert_eq!(v["videoCodec"], "hevc");
        assert_eq!(v["dynamicRange"], "SDR");
        assert_eq!(v["handshakeKey"], "AQEBAQEBAQEBAQEBAQEBAQ==");
        let avc = launch_spec(&StreamConfig { hevc: false, hdr: false, ..c }, &[1u8; 16], 1454);
        assert!(avc.contains("\"videoCodec\":\"avc\""));
    }

    #[test]
    fn after_streaminfo_acks_then_connects_a_controller() {
        let m = after_streaminfo();
        assert_eq!(m[0], (9, proto::bare(proto::kind::STREAMINFOACK)));
        assert_eq!(m[1].0, 1);
        let f = proto::fields(&m[1].1).unwrap();
        assert_eq!(proto::get_u(&f, 1), Some(proto::kind::CONTROLLERCONNECTION));
    }
}
