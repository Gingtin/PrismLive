//! AcFun Live link protocol (`wss://link.xiatou.com/`): `0xABCD` v1 + AES-128-CBC + protobuf.

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use prism_core_types::{DanmakuEvent, DanmakuKind, PrismError, PrismResult};

use crate::protocol::wire::{
    aes128_cbc_decrypt, aes128_cbc_encrypt, bounded_gzip_decode, now_ms, random_bytes, ProtoMsg,
    ProtoWriter, MAX_DECOMPRESSED_BYTES,
};

pub const ENDPOINT: &str = "wss://link.xiatou.com/";
pub const MAGIC: u16 = 0xABCD;
pub const VERSION: u16 = 1;
pub const APP_ID: u64 = 13;
pub const KPN: &str = "ACFUN_APP";
pub const KPF: &str = "PC_WEB";
pub const SUB_BIZ: &str = "mainApp";
pub const SDK_VERSION: &str = "kwai-acfun-live-link";
pub const REGISTER_CMD: &str = "Basic.Register";
pub const KEEP_ALIVE_CMD: &str = "Basic.KeepAlive";
pub const ROOM_CMD: &str = "Global.ZtLiveInteractive.CsCmd";
pub const MESSAGE_CMD: &str = "Push.ZtLiveInteractive.Message";
pub const PUSH_PREFIX: &str = "Push.";
pub const ENTER_ROOM_ACK: &str = "ZtLiveCsEnterRoomAck";

pub struct AcfunPacket {
    pub command: String,
    pub seq_id: u64,
    pub payload: Vec<u8>,
    pub error_code: u64,
}

#[derive(Debug, Default)]
pub struct AcfunPushResult {
    pub events: Vec<DanmakuEvent>,
    pub ticket_invalid: bool,
    pub status_changed: Option<u64>,
}

pub fn decode_security_key(security_b64: &str) -> Option<[u8; 16]> {
    let raw = BASE64.decode(security_b64.trim().as_bytes()).ok()?;
    let arr: [u8; 16] = raw.try_into().ok()?;
    Some(arr)
}

fn frame_packet(header: &[u8], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + header.len() + payload.len());
    out.extend_from_slice(&MAGIC.to_be_bytes());
    out.extend_from_slice(&VERSION.to_be_bytes());
    out.extend_from_slice(&(header.len() as u32).to_be_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(header);
    out.extend_from_slice(payload);
    out
}

fn seal(plain: &[u8], key: &[u8; 16]) -> PrismResult<Vec<u8>> {
    let iv = random_bytes::<16>(b"acfun-iv");
    let ct = aes128_cbc_encrypt(plain, key, &iv)?;
    let mut out = Vec::with_capacity(16 + ct.len());
    out.extend_from_slice(&iv);
    out.extend_from_slice(&ct);
    Ok(out)
}

fn open(sealed: &[u8], key: &[u8; 16]) -> PrismResult<Vec<u8>> {
    if sealed.len() < 32 {
        return Err(PrismError::Parse {
            platform: "acfun".to_string(),
            message: "sealed payload shorter than two blocks".to_string(),
        });
    }
    let iv: [u8; 16] = sealed[..16].try_into().map_err(|_| PrismError::Parse {
        platform: "acfun".to_string(),
        message: "invalid iv slice".to_string(),
    })?;
    aes128_cbc_decrypt(&sealed[16..], key, &iv)
}

pub struct AcfunLink {
    pub uid: u64,
    pub device_id: String,
    pub token: String,
    pub live_id: String,
    pub enter_room_attach: String,
    security_key: [u8; 16],
    session_key: Option<[u8; 16]>,
    instance_id: u64,
    seq: u64,
    hb_seq: u64,
}

impl AcfunLink {
    pub fn new(
        uid: u64,
        device_id: String,
        token: String,
        live_id: String,
        enter_room_attach: String,
        security_key: [u8; 16],
    ) -> Self {
        Self {
            uid,
            device_id,
            token,
            live_id,
            enter_room_attach,
            security_key,
            session_key: None,
            instance_id: 0,
            seq: 1,
            hb_seq: 0,
        }
    }

    pub fn registered(&self) -> bool {
        self.session_key.is_some()
    }

    pub fn register(&mut self) -> PrismResult<Vec<u8>> {
        let mut app_info = ProtoWriter::new();
        app_info.write_string(1, "link-sdk");
        app_info.write_string(4, "1.2.1");

        let mut dev_info = ProtoWriter::new();
        dev_info.write_varint(1, 6);
        dev_info.write_string(3, "h5");
        dev_info.write_string(5, &self.device_id);

        let mut common = ProtoWriter::new();
        common.write_string(1, KPN);
        common.write_string(2, KPF);
        common.write_varint(4, self.uid);
        common.write_string(5, &self.device_id);

        let mut req = ProtoWriter::new();
        req.write_bytes(1, &app_info.into_bytes());
        req.write_bytes(2, &dev_info.into_bytes());
        req.write_varint(4, 1);
        req.write_varint(5, 1);
        req.write_varint(8, 0);
        req.write_bytes(11, &common.into_bytes());

        self.send_cmd(REGISTER_CMD, Some(&req.into_bytes()), true, None, true)
    }

    pub fn keep_alive(&mut self) -> PrismResult<Vec<u8>> {
        let mut body = ProtoWriter::new();
        body.write_varint(1, 1);
        body.write_varint(2, 1);
        self.send_cmd(KEEP_ALIVE_CMD, Some(&body.into_bytes()), false, None, true)
    }

    pub fn enter_room(&mut self, ticket: &str, reconnects: u64) -> PrismResult<Vec<u8>> {
        let mut inner = ProtoWriter::new();
        inner.write_varint(1, 0);
        inner.write_varint(2, reconnects);
        inner.write_string(4, &self.enter_room_attach);
        inner.write_string(5, SDK_VERSION);
        self.room_cmd("ZtLiveCsEnterRoom", &inner.into_bytes(), ticket)
    }

    pub fn heartbeat(&mut self, ticket: &str) -> PrismResult<Vec<u8>> {
        let seq = self.hb_seq;
        self.hb_seq = self.hb_seq.wrapping_add(1);
        let mut inner = ProtoWriter::new();
        inner.write_varint(1, now_ms());
        inner.write_varint(2, seq);
        self.room_cmd("ZtLiveCsHeartbeat", &inner.into_bytes(), ticket)
    }

    pub fn push_ack(&mut self, command: &str, seq_id: u64) -> PrismResult<Vec<u8>> {
        self.send_cmd(command, None, false, Some(seq_id), false)
    }

    fn room_cmd(&mut self, cmd_type: &str, payload: &[u8], ticket: &str) -> PrismResult<Vec<u8>> {
        let mut cs = ProtoWriter::new();
        cs.write_string(1, cmd_type);
        cs.write_bytes(2, payload);
        cs.write_string(3, ticket);
        cs.write_string(4, &self.live_id);
        self.send_cmd(ROOM_CMD, Some(&cs.into_bytes()), false, None, true)
    }

    fn send_cmd(
        &mut self,
        command: &str,
        data: Option<&[u8]>,
        service_token: bool,
        header_seq: Option<u64>,
        advance: bool,
    ) -> PrismResult<Vec<u8>> {
        let seq = self.seq;
        let mut up = ProtoWriter::new();
        up.write_string(1, command);
        up.write_varint(2, seq);
        up.write_varint(3, 1);
        if let Some(d) = data {
            up.write_bytes(4, d);
        }
        up.write_string(9, SUB_BIZ);
        let plain = up.into_bytes();

        let key = if service_token {
            self.security_key
        } else {
            self.session_key.ok_or_else(|| PrismError::Parse {
                platform: "acfun".to_string(),
                message: format!("{command} before register session key"),
            })?
        };

        let mut hdr = ProtoWriter::new();
        hdr.write_varint(1, APP_ID);
        hdr.write_varint(2, self.uid);
        hdr.write_varint(3, self.instance_id);
        hdr.write_varint(7, plain.len() as u64);
        hdr.write_varint(8, if service_token { 1 } else { 2 });
        if service_token {
            let mut tok = ProtoWriter::new();
            tok.write_varint(1, 1);
            tok.write_string(2, &self.token);
            hdr.write_bytes(9, &tok.into_bytes());
        }
        hdr.write_varint(10, header_seq.unwrap_or(seq));
        hdr.write_string(12, KPN);
        if advance {
            self.seq = self.seq.wrapping_add(1);
        }
        Ok(frame_packet(&hdr.into_bytes(), &seal(&plain, &key)?))
    }

    pub fn read(&mut self, frame: &[u8]) -> PrismResult<AcfunPacket> {
        if frame.len() < 12 {
            return Err(PrismError::Parse {
                platform: "acfun".to_string(),
                message: "frame shorter than prefix".to_string(),
            });
        }
        let magic = u16::from_be_bytes([frame[0], frame[1]]);
        if magic != MAGIC {
            return Err(PrismError::Parse {
                platform: "acfun".to_string(),
                message: "invalid frame magic".to_string(),
            });
        }
        let hdr_len = u32::from_be_bytes([frame[4], frame[5], frame[6], frame[7]]) as usize;
        let pay_len = u32::from_be_bytes([frame[8], frame[9], frame[10], frame[11]]) as usize;
        if 12 + hdr_len + pay_len != frame.len() {
            return Err(PrismError::Parse {
                platform: "acfun".to_string(),
                message: "frame size mismatch".to_string(),
            });
        }
        let hdr = ProtoMsg::decode(&frame[12..12 + hdr_len])?;
        let sealed = &frame[12 + hdr_len..];
        let plain = match hdr.uint(8).unwrap_or(0) {
            0 => sealed.to_vec(),
            1 => open(sealed, &self.security_key)?,
            2 => {
                let sk = self.session_key.ok_or_else(|| PrismError::Parse {
                    platform: "acfun".to_string(),
                    message: "mode 2 frame before session key".to_string(),
                })?;
                open(sealed, &sk)?
            }
            other => {
                return Err(PrismError::Parse {
                    platform: "acfun".to_string(),
                    message: format!("unsupported encryption mode {other}"),
                });
            }
        };
        let down = ProtoMsg::decode(&plain)?;
        let packet = AcfunPacket {
            command: down.string(1).unwrap_or_default(),
            seq_id: hdr.uint(10).unwrap_or(0),
            payload: down.bytes(4).unwrap_or(&[]).to_vec(),
            error_code: down.uint(3).unwrap_or(0),
        };
        if packet.command == REGISTER_CMD && packet.error_code == 0 {
            if let Ok(ans) = ProtoMsg::decode(&packet.payload) {
                if let Some(sk_bytes) = ans.bytes(2) {
                    if let Ok(arr) = <[u8; 16]>::try_from(sk_bytes) {
                        self.session_key = Some(arr);
                        self.instance_id = ans.uint(3).unwrap_or(0);
                    }
                }
            }
        }
        Ok(packet)
    }
}

pub fn decode_ack(payload: &[u8]) -> PrismResult<(String, u64)> {
    let msg = ProtoMsg::decode(payload)?;
    Ok((msg.string(1).unwrap_or_default(), msg.uint(2).unwrap_or(0)))
}

pub fn decode_push(payload: &[u8]) -> AcfunPushResult {
    let mut out = AcfunPushResult::default();
    let Ok(msg) = ProtoMsg::decode(payload) else {
        return out;
    };
    let raw_body = msg.bytes(3).unwrap_or(&[]);
    let body = if msg.uint(2) == Some(2) {
        match bounded_gzip_decode(raw_body, MAX_DECOMPRESSED_BYTES) {
            Ok(d) => d,
            Err(_) => return out,
        }
    } else {
        raw_body.to_vec()
    };
    match msg.string(1).as_deref().unwrap_or("") {
        "ZtLiveScActionSignal" => {
            let Ok(list) = ProtoMsg::decode(&body) else {
                return out;
            };
            for item_bytes in list.all_bytes(1) {
                let Ok(item) = ProtoMsg::decode(item_bytes) else {
                    continue;
                };
                match item.string(1).as_deref().unwrap_or("") {
                    "CommonActionSignalComment" => {
                        for p in item.all_bytes(2) {
                            if let Ok(sig) = ProtoMsg::decode(p) {
                                let text = sig.string(1).unwrap_or_default();
                                let user = sig.message(3);
                                if !text.is_empty() {
                                    let sender = user.and_then(|u| u.string(2)).unwrap_or_default();
                                    let ts = sig.uint(2).filter(|&t| t > 0).unwrap_or_else(now_ms);
                                    out.events.push(DanmakuEvent {
                                        id: 0,
                                        kind: DanmakuKind::Chat,
                                        sender,
                                        text,
                                        color_rgb: 0xFF_FFFF,
                                        repeat_count: 1,
                                        timestamp_ms: ts,
                                    });
                                }
                            }
                        }
                    }
                    "CommonActionSignalGift" => {
                        for p in item.all_bytes(2) {
                            if let Ok(sig) = ProtoMsg::decode(p) {
                                let gid = sig.uint(3).unwrap_or(0);
                                let Some(user) = sig.message(1) else {
                                    continue;
                                };
                                if gid > 0 {
                                    let cnt = sig.uint(4).unwrap_or(1).max(1) as u32;
                                    out.events.push(DanmakuEvent {
                                        id: 0,
                                        kind: DanmakuKind::Gift,
                                        sender: user.string(2).unwrap_or_default(),
                                        text: format!("Gift #{gid} ×{cnt}"),
                                        color_rgb: 0xFFD700,
                                        repeat_count: cnt,
                                        timestamp_ms: sig
                                            .uint(2)
                                            .filter(|&t| t > 0)
                                            .unwrap_or_else(now_ms),
                                    });
                                }
                            }
                        }
                    }
                    "AcfunActionSignalThrowBanana" => {
                        for p in item.all_bytes(2) {
                            if let Ok(sig) = ProtoMsg::decode(p) {
                                let Some(user) = sig.message(1) else {
                                    continue;
                                };
                                let cnt = sig.uint(2).unwrap_or(1).max(1) as u32;
                                out.events.push(DanmakuEvent {
                                    id: 0,
                                    kind: DanmakuKind::Gift,
                                    sender: user.string(2).unwrap_or_default(),
                                    text: format!("香蕉 ×{cnt}"),
                                    color_rgb: 0xFFD700,
                                    repeat_count: cnt,
                                    timestamp_ms: sig
                                        .uint(3)
                                        .filter(|&t| t > 0)
                                        .unwrap_or_else(now_ms),
                                });
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        "ZtLiveScTicketInvalid" => out.ticket_invalid = true,
        "ZtLiveScStatusChanged" => {
            if let Ok(st) = ProtoMsg::decode(&body) {
                out.status_changed = st.uint(1);
            }
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;

    #[test]
    fn roundtrips_acfun_register_encryption_and_gzip_comment() {
        let key = [7u8; 16];
        let sk = [9u8; 16];
        let mut link = AcfunLink::new(
            12345,
            "did".to_string(),
            "tok".to_string(),
            "live1".to_string(),
            "attach".to_string(),
            key,
        );
        let reg_frame = link.register().unwrap();
        assert_eq!(u16::from_be_bytes([reg_frame[0], reg_frame[1]]), MAGIC);

        let mut ans = ProtoWriter::new();
        ans.write_bytes(2, &sk);
        ans.write_varint(3, 88);
        let mut down = ProtoWriter::new();
        down.write_string(1, REGISTER_CMD);
        down.write_varint(3, 0);
        down.write_bytes(4, &ans.into_bytes());
        let mut hdr = ProtoWriter::new();
        hdr.write_varint(8, 1);
        hdr.write_varint(10, 1);
        let reply = frame_packet(&hdr.into_bytes(), &seal(&down.into_bytes(), &key).unwrap());
        let pkt = link.read(&reply).unwrap();
        assert_eq!(pkt.command, REGISTER_CMD);
        assert!(link.registered());

        let mut user = ProtoWriter::new();
        user.write_varint(1, 55);
        user.write_string(2, "Ac观众");
        let mut comment = ProtoWriter::new();
        comment.write_string(1, "猴子好");
        comment.write_varint(2, 1_700_000_000_000);
        comment.write_bytes(3, &user.into_bytes());
        let mut sig = ProtoWriter::new();
        sig.write_string(1, "CommonActionSignalComment");
        sig.write_bytes(2, &comment.into_bytes());
        let mut list = ProtoWriter::new();
        list.write_bytes(1, &sig.into_bytes());
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&list.into_bytes()).unwrap();
        let mut push = ProtoWriter::new();
        push.write_string(1, "ZtLiveScActionSignal");
        push.write_varint(2, 2);
        push.write_bytes(3, &gz.finish().unwrap());
        let decoded = decode_push(&push.into_bytes());
        assert_eq!(decoded.events.len(), 1);
        assert_eq!(decoded.events[0].sender, "Ac观众");
        assert_eq!(decoded.events[0].text, "猴子好");
    }
}
