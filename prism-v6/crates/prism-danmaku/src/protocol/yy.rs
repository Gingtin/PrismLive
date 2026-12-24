//! YY H5 single-channel binary WebSocket danmaku protocol (`wss://h5-sinchl.yy.com/websocket`).

use prism_core_types::{DanmakuEvent, DanmakuKind, PrismError, PrismResult};

use crate::protocol::wire::{decode_entities, now_ms, random_uuid_v4};

pub const WS_BASE_URL: &str = "wss://h5-sinchl.yy.com/websocket";
pub const H5_VERSION: &str = "3.2.10";
const APPLICATION_ID: u32 = 259;
const DEVICE_ID: &str = "B8-97-5A-17-AD-4D";
const ANONYMOUS_LOGIN_REQ: u32 = 778244;
const ANONYMOUS_LOGIN_RESP: u32 = 778500;
const ANONYMOUS_LOGIN_REAL: u32 = 20078;
const AP_LOGIN_REQ: u32 = 775684;
const AP_LOGIN_RESP: u32 = 775940;
const AP_PING_REQ: u32 = 794116;
const AP_ROUTER_RESP: u32 = 512011;
const CHANNEL_ROUTER_REQ: u32 = 513035;
const JOIN_CHANNEL_REQ: u32 = 2048258;
const JOIN_CHANNEL_RESP: u32 = 2048514;
const JOIN_USER_GROUP: u32 = 537944;
const USER_GROUP_MSG: u32 = 533080;
const BY_SID_MSG: u32 = 28760;
const TEXT_CHAT_URI: u32 = 3104600;
const SUBSCRIBE_APP_IDS: u32 = 538456;
const CHAT_APP_ID: u32 = 31;
const JOINED_STATUS: u8 = 4;

pub fn endpoint_url(uuid: &str) -> String {
    format!("{WS_BASE_URL}?appid=yymwebh5&version={H5_VERSION}&uuid={uuid}")
}

pub fn make_uuid() -> String {
    random_uuid_v4()
}

pub struct YyReader<'a> {
    bytes: &'a [u8],
    offset: usize,
    pub uri: u32,
}

impl<'a> YyReader<'a> {
    pub fn new(bytes: &'a [u8], has_header: bool) -> PrismResult<Self> {
        let mut r = Self {
            bytes,
            offset: 0,
            uri: 0,
        };
        if has_header {
            let len = r.read_u32()? as usize;
            r.uri = r.read_u32()?;
            let _code = r.read_u16()?;
            if len < 10 || len > bytes.len() {
                return Err(PrismError::Parse {
                    platform: "yy".to_string(),
                    message: format!("packet length {len} invalid for {}", bytes.len()),
                });
            }
        }
        Ok(r)
    }

    fn avail(&self) -> usize {
        self.bytes.len().saturating_sub(self.offset)
    }

    fn take(&mut self, n: usize) -> PrismResult<&'a [u8]> {
        let end = self
            .offset
            .checked_add(n)
            .ok_or_else(|| PrismError::Parse {
                platform: "yy".to_string(),
                message: "length overflow".to_string(),
            })?;
        let slice = self
            .bytes
            .get(self.offset..end)
            .ok_or_else(|| PrismError::Parse {
                platform: "yy".to_string(),
                message: "truncated packet".to_string(),
            })?;
        self.offset = end;
        Ok(slice)
    }

    pub fn read_u8(&mut self) -> PrismResult<u8> {
        Ok(self.take(1)?[0])
    }

    pub fn read_u16(&mut self) -> PrismResult<u16> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    pub fn read_u32(&mut self) -> PrismResult<u32> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn read_u64(&mut self) -> PrismResult<u64> {
        let lo = u64::from(self.read_u32()?);
        let hi = u64::from(self.read_u32()?);
        Ok(lo | (hi << 32))
    }

    pub fn read_bytes16(&mut self) -> PrismResult<&'a [u8]> {
        let n = usize::from(self.read_u16()?);
        self.take(n)
    }

    pub fn read_bytes32(&mut self) -> PrismResult<&'a [u8]> {
        let n = usize::try_from(self.read_u32()?).map_err(|_| PrismError::Parse {
            platform: "yy".to_string(),
            message: "bytes32 overflow".to_string(),
        })?;
        self.take(n)
    }

    pub fn read_str(&mut self) -> PrismResult<String> {
        Ok(self.read_bytes16()?.iter().map(|&b| b as char).collect())
    }

    pub fn read_utf8(&mut self) -> PrismResult<String> {
        Ok(String::from_utf8_lossy(self.read_bytes16()?).into_owned())
    }

    pub fn read_ucs2_32(&mut self) -> PrismResult<String> {
        let b = self.read_bytes32()?;
        let units: Vec<u16> = b
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        Ok(String::from_utf16_lossy(&units))
    }
}

pub struct YyWriter {
    buf: Vec<u8>,
    has_header: bool,
}

impl YyWriter {
    pub fn bare() -> Self {
        Self {
            buf: Vec::new(),
            has_header: false,
        }
    }

    pub fn packet(uri: u32) -> Self {
        let mut w = Self {
            buf: Vec::new(),
            has_header: true,
        };
        w.write_u32(10);
        w.write_u32(uri);
        w.write_u16(200);
        w
    }

    pub fn write_u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    pub fn write_u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_u64(&mut self, v: u64) {
        self.write_u32((v & 0xffff_ffff) as u32);
        self.write_u32((v >> 32) as u32);
    }

    pub fn write_bytes16(&mut self, b: &[u8]) {
        self.write_u16(b.len() as u16);
        self.buf.extend_from_slice(b);
    }

    pub fn write_bytes32(&mut self, b: &[u8]) {
        self.write_u32(b.len() as u32);
        self.buf.extend_from_slice(b);
    }

    pub fn write_str(&mut self, s: &str) {
        self.write_bytes16(s.as_bytes());
    }

    pub fn finish(mut self) -> Vec<u8> {
        if self.has_header && self.buf.len() >= 4 {
            let len = (self.buf.len() as u32).to_le_bytes();
            self.buf[0..4].copy_from_slice(&len);
        }
        self.buf
    }
}

pub fn extract_chat_text(raw: &str) -> String {
    let text = raw.trim();
    if !text.starts_with("<?xml") && !text.starts_with("<msg") {
        return text.to_string();
    }
    let mut out = String::new();
    let mut rest = text;
    while let Some(pos) = rest.find("<txt") {
        let after = &rest[pos + 4..];
        let Some(gt) = after.find('>') else {
            break;
        };
        let attrs = &after[..gt];
        if let Some(dpos) = attrs.find("data=") {
            let val_part = attrs[dpos + 5..].trim_start();
            if let Some(quote) = val_part.chars().next().filter(|&c| c == '"' || c == '\'') {
                let inner = &val_part[1..];
                if let Some(end_q) = inner.find(quote) {
                    out.push_str(&decode_entities(&inner[..end_q]));
                }
            }
        }
        rest = &after[gt + 1..];
    }
    out.trim().to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YyPhase {
    Idle,
    WaitingUdb,
    WaitingAp,
    WaitingJoin,
    Joined,
    Failed,
}

#[derive(Debug, Default)]
pub struct YyBatch {
    pub outbound: Vec<Vec<u8>>,
    pub events: Vec<DanmakuEvent>,
    pub became_ready: bool,
    pub failure: Option<String>,
}

pub struct YySession {
    pub top_sid: u32,
    pub sub_sid: u32,
    pub uuid: String,
    pub phase: YyPhase,
    uid: u64,
    username: String,
    password: String,
    cookie: Vec<u8>,
    trace_seq: u32,
}

impl YySession {
    pub fn new(top_sid: u32, sub_sid: u32, uuid: String) -> Self {
        Self {
            top_sid,
            sub_sid,
            uuid,
            phase: YyPhase::Idle,
            uid: 0,
            username: String::new(),
            password: String::new(),
            cookie: Vec::new(),
            trace_seq: 0,
        }
    }

    pub fn begin_handshake(&mut self) -> Vec<u8> {
        self.phase = YyPhase::WaitingUdb;
        self.uid = 0;
        self.username.clear();
        self.password.clear();
        self.cookie.clear();
        self.trace_seq = 0;
        let mut payload = YyWriter::bare();
        payload.write_str("");
        payload.write_u32(0);
        payload.write_str(DEVICE_ID);
        payload.write_str(DEVICE_ID);
        payload.write_u32(0);
        payload.write_str("yymwebh5");
        let mut pkt = YyWriter::packet(ANONYMOUS_LOGIN_REQ);
        pkt.write_str("");
        pkt.write_u32(19822);
        pkt.write_bytes32(&payload.finish());
        pkt.finish()
    }

    pub fn heartbeat(&self) -> Option<Vec<u8>> {
        if matches!(
            self.phase,
            YyPhase::Idle | YyPhase::WaitingUdb | YyPhase::Failed
        ) {
            return None;
        }
        let mut pkt = YyWriter::packet(AP_PING_REQ);
        pkt.write_u32(0);
        Some(pkt.finish())
    }

    pub fn consume(&mut self, frame: &[u8]) -> YyBatch {
        let mut batch = YyBatch::default();
        let mut offset = 0usize;
        while offset < frame.len() {
            if frame.len() - offset < 10 {
                break;
            }
            let len = u32::from_le_bytes([
                frame[offset],
                frame[offset + 1],
                frame[offset + 2],
                frame[offset + 3],
            ]) as usize;
            if len < 10 || offset + len > frame.len() {
                break;
            }
            self.handle_packet(&frame[offset..offset + len], &mut batch);
            offset += len;
        }
        batch
    }

    fn handle_packet(&mut self, packet: &[u8], batch: &mut YyBatch) {
        let Ok(mut r) = YyReader::new(packet, true) else {
            return;
        };
        let res = match r.uri {
            ANONYMOUS_LOGIN_RESP => self.read_anon_login(&mut r, batch),
            AP_LOGIN_RESP => self.read_ap_login(&mut r, batch),
            AP_ROUTER_RESP => self.read_router(&mut r, batch),
            USER_GROUP_MSG => self.read_user_group(&mut r, batch),
            BY_SID_MSG => self.read_by_sid(&mut r, batch),
            _ => Ok(()),
        };
        if let Err(err) = res {
            if matches!(
                self.phase,
                YyPhase::WaitingUdb | YyPhase::WaitingAp | YyPhase::WaitingJoin
            ) {
                self.fail(batch, format!("yy handshake malformed: {err}"));
            }
        }
    }

    fn read_anon_login(&mut self, r: &mut YyReader<'_>, batch: &mut YyBatch) -> PrismResult<()> {
        if self.phase != YyPhase::WaitingUdb {
            return Ok(());
        }
        let _ = r.read_str()?;
        let env_code = r.read_u32()?;
        let real_uri = r.read_u32()?;
        let payload = r.read_bytes32()?;
        if real_uri != ANONYMOUS_LOGIN_REAL {
            self.fail(batch, format!("yy unknown login uri {real_uri}"));
            return Ok(());
        }
        let mut f = YyReader::new(payload, false)?;
        let _ = f.read_str()?;
        let result_code = f.read_u32()?;
        let uid32 = f.read_u32()?;
        let _yyid = f.read_u32()?;
        self.username = f.read_str()?;
        self.password = f.read_str()?;
        self.cookie = f.read_bytes16()?.to_vec();
        let _ticket = f.read_bytes16()?;
        let _ = f.read_str()?;
        let _ = f.read_str()?;
        self.uid = if f.avail() >= 8 {
            f.read_u64()?
        } else {
            u64::from(uid32)
        };
        if !matches!(env_code, 0 | 200) || !matches!(result_code, 0 | 200) || self.uid == 0 {
            self.fail(
                batch,
                format!("yy anon login failed: {env_code}/{result_code}"),
            );
            return Ok(());
        }
        self.phase = YyPhase::WaitingAp;
        batch.outbound.push(self.ap_login());
        Ok(())
    }

    fn read_ap_login(&mut self, r: &mut YyReader<'_>, batch: &mut YyBatch) -> PrismResult<()> {
        if self.phase != YyPhase::WaitingAp {
            return Ok(());
        }
        let _ = r.read_u32()?;
        let code = r.read_u32()?;
        let _ = r.read_str()?;
        if code != 200 {
            self.fail(batch, format!("yy ap login failed: {code}"));
            return Ok(());
        }
        self.phase = YyPhase::WaitingJoin;
        batch.outbound.push(self.join_channel());
        batch.outbound.push(self.subscribe_app_ids());
        Ok(())
    }

    fn read_router(&mut self, r: &mut YyReader<'_>, batch: &mut YyBatch) -> PrismResult<()> {
        let _ = r.read_str()?;
        let real_uri = r.read_u32()?;
        let resp_code = r.read_u16()?;
        let payload = r.read_bytes32()?;
        if resp_code != 0 && resp_code != 200 {
            if real_uri == JOIN_CHANNEL_RESP {
                self.fail(batch, format!("yy channel route failed: {resp_code}"));
            }
            return Ok(());
        }
        if real_uri == JOIN_CHANNEL_RESP {
            self.read_join(&mut YyReader::new(payload, false)?, batch)?;
        } else if real_uri == USER_GROUP_MSG {
            self.read_user_group(&mut YyReader::new(payload, false)?, batch)?;
        }
        Ok(())
    }

    fn read_join(&mut self, r: &mut YyReader<'_>, batch: &mut YyBatch) -> PrismResult<()> {
        if self.phase != YyPhase::WaitingJoin {
            return Ok(());
        }
        let top = r.read_u32()?;
        let _ = r.read_u32()?;
        let sub = r.read_u32()?;
        let _ = r.read_u32()?;
        let _ = r.read_u32()?;
        let status = r.read_u8()?;
        let err = r.read_utf8()?;
        if status != JOINED_STATUS || top != self.top_sid || sub != self.sub_sid {
            self.fail(
                batch,
                format!("yy join rejected: {status} {err}")
                    .trim()
                    .to_string(),
            );
            return Ok(());
        }
        self.phase = YyPhase::Joined;
        batch.outbound.push(self.user_group_sub(true));
        batch.outbound.push(self.user_group_sub(false));
        batch.became_ready = true;
        Ok(())
    }

    fn read_user_group(&mut self, r: &mut YyReader<'_>, batch: &mut YyBatch) -> PrismResult<()> {
        let _ = r.read_u64()?;
        let _ = r.read_u64()?;
        let app_id = r.read_u32()?;
        let data = r.read_bytes32()?;
        self.read_service(app_id, data, batch);
        Ok(())
    }

    fn read_by_sid(&mut self, r: &mut YyReader<'_>, batch: &mut YyBatch) -> PrismResult<()> {
        let app_id = u32::from(r.read_u16()?);
        let _ = r.read_u32()?;
        let data = r.read_bytes16()?;
        self.read_service(app_id, data, batch);
        Ok(())
    }

    fn read_service(&self, app_id: u32, data: &[u8], batch: &mut YyBatch) {
        if self.phase != YyPhase::Joined || app_id != CHAT_APP_ID {
            return;
        }
        let Ok(mut r) = YyReader::new(data, true) else {
            return;
        };
        if r.uri != TEXT_CHAT_URI {
            return;
        }
        let Ok(ev_opt) = self.read_chat(&mut r) else {
            return;
        };
        if let Some(ev) = ev_opt {
            batch.events.push(ev);
        }
    }

    fn read_chat(&self, r: &mut YyReader<'_>) -> PrismResult<Option<DanmakuEvent>> {
        let _sender_uid = r.read_u32()?;
        let chat_top = r.read_u32()?;
        let chat_sub = r.read_u32()?;
        if chat_top != self.top_sid || chat_sub != self.sub_sid {
            return Ok(None);
        }
        let chat_len = usize::from(r.read_u16()?);
        let chat_end = r.offset.saturating_add(chat_len);
        let _effects = r.read_u32()?;
        let _font = r.read_ucs2_32()?;
        let color = r.read_u32()? & 0xff_ffff;
        let _height = r.read_u32()?;
        let text = extract_chat_text(&r.read_ucs2_32()?);
        let _mode = r.read_u32()?;
        if r.offset > chat_end || chat_end > r.bytes.len() {
            return Ok(None);
        }
        r.offset = chat_end;
        let _ = r.read_str()?;
        let _ = r.read_str()?;
        let user_name = if r.avail() > 0 {
            r.read_utf8()?.trim().to_string()
        } else {
            String::new()
        };
        if text.is_empty() {
            return Ok(None);
        }
        Ok(Some(DanmakuEvent {
            id: 0,
            kind: DanmakuKind::Chat,
            sender: if user_name.is_empty() {
                "YY用户".to_string()
            } else {
                user_name
            },
            text,
            color_rgb: if color == 0 { 0xFF_FFFF } else { color },
            repeat_count: 1,
            timestamp_ms: now_ms(),
        }))
    }

    fn ap_login(&self) -> Vec<u8> {
        let mut auth = YyWriter::bare();
        auth.write_str(&self.username);
        auth.write_str(&self.password);
        auth.write_u32(2);
        auth.write_u32(0);
        auth.write_u32(0);
        auth.write_str("yytianlaitv");
        auth.write_str(DEVICE_ID);
        auth.write_str("yymwebn_yymwebh5");
        auth.write_u32(0);
        auth.write_u32(0);
        auth.write_u32(0);
        auth.write_u32(0);
        auth.write_str(&self.uuid);

        let mut pkt = YyWriter::packet(AP_LOGIN_REQ);
        pkt.write_bytes32(&auth.finish());
        pkt.write_u32(APPLICATION_ID);
        pkt.write_u64(self.uid);
        pkt.write_u8(0);
        pkt.write_bytes16(&[]);
        pkt.write_bytes16(&self.cookie);
        pkt.write_str(&format!("{APPLICATION_ID}:0"));
        pkt.write_str("");
        pkt.write_str("");
        pkt.write_str("");
        pkt.write_u8(0);
        pkt.write_u32(0);
        pkt.write_u32(0);
        pkt.write_u32(0xffff_ffff);
        pkt.write_str("");
        pkt.write_u32(1);
        pkt.write_str("BCIFVer");
        pkt.write_str("V2");
        pkt.finish()
    }

    fn subscribe_app_ids(&self) -> Vec<u8> {
        let app_ids = [CHAT_APP_ID, 101, 102, 103, 17];
        let mut w = YyWriter::packet(SUBSCRIBE_APP_IDS);
        w.write_u64(self.uid);
        w.write_u32(app_ids.len() as u32);
        for id in app_ids {
            w.write_u32(id);
        }
        w.finish()
    }

    fn join_channel(&mut self) -> Vec<u8> {
        let mut payload = YyWriter::bare();
        payload.write_u32((self.uid & 0xffff_ffff) as u32);
        payload.write_u32(self.top_sid);
        payload.write_u32(self.sub_sid);
        payload.write_u32(2);
        payload.write_u32(2);
        payload.write_str("0");
        payload.write_u32(3);
        payload.write_str("1");
        payload.write_u64(self.uid);
        self.channel_router(JOIN_CHANNEL_REQ, "channelAuther", &payload.finish())
    }

    fn channel_router(&mut self, real_uri: u32, service: &str, payload: &[u8]) -> Vec<u8> {
        let seq = self.trace_seq;
        self.trace_seq = self.trace_seq.wrapping_add(1);
        let trace = format!("F{}_yymwebh5_12345_{seq}", self.uid);
        let mut top_bytes = YyWriter::bare();
        top_bytes.write_u32(self.top_sid);
        let top_val = top_bytes.finish();
        let exts = [(1u32, top_val.as_slice()), (103u32, trace.as_bytes())];

        let mut hdr = YyWriter::bare();
        hdr.write_u32(0x0100_0008);
        hdr.write_u32(real_uri);
        hdr.write_u32(0x0200_0010);
        hdr.write_u32(APPLICATION_ID);
        hdr.write_u64(self.uid);
        hdr.write_u32(0x0400_000c);
        hdr.write_u32(0);
        hdr.write_u32(0);
        hdr.write_u32(0x0500_0008);
        hdr.write_u32(0);
        hdr.write_u32(0x0600_0000 | (22 + service.len() as u32));
        hdr.write_u32(0);
        hdr.write_u16(0);
        hdr.write_u32(0);
        hdr.write_str(service);
        hdr.write_u32(0);
        hdr.write_str("");
        let mut ext_len = 8u32;
        for (_, v) in &exts {
            ext_len += 6 + v.len() as u32;
        }
        hdr.write_u32(0x0700_0000 | ext_len);
        hdr.write_u32(exts.len() as u32);
        for (k, v) in &exts {
            hdr.write_u32(*k);
            hdr.write_bytes16(v);
        }
        hdr.write_u32(0x0800_0006);
        hdr.write_str("");
        hdr.write_u32(0xff78_7878);

        let mut pkt = YyWriter::packet(CHANNEL_ROUTER_REQ);
        pkt.write_str("");
        pkt.write_u32(real_uri);
        pkt.write_u16(0);
        pkt.write_bytes32(payload);
        pkt.write_bytes32(&hdr.finish());
        pkt.finish()
    }

    fn user_group_sub(&self, include_channel: bool) -> Vec<u8> {
        let mut groups = vec![[1u32, 0, self.top_sid, 0], [2, 0, self.sub_sid, 0]];
        if include_channel {
            groups.extend_from_slice(&[
                [1024, APPLICATION_ID, self.sub_sid, self.top_sid],
                [768, APPLICATION_ID, 0, self.top_sid],
                [256, APPLICATION_ID, 0, self.top_sid],
                [256, APPLICATION_ID, self.sub_sid, self.top_sid],
            ]);
        }
        let mut w = YyWriter::packet(JOIN_USER_GROUP);
        w.write_u64(self.uid);
        w.write_u32(groups.len() as u32);
        for g in groups {
            for v in g {
                w.write_u32(v);
            }
        }
        w.write_str("");
        w.finish()
    }

    fn fail(&mut self, batch: &mut YyBatch, msg: String) {
        self.phase = YyPhase::Failed;
        if batch.failure.is_none() {
            batch.failure = Some(msg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_xml_chat_and_roundtrips_yy_session_chat() {
        assert_eq!(
            extract_chat_text(r#"<?xml version="1.0"?><msg><txt data="Hello &amp; 你好" /></msg>"#),
            "Hello & 你好"
        );
        let mut sess = YySession::new(10, 20, "uuid-test".to_string());
        let first = sess.begin_handshake();
        assert!(first.len() > 10);
        sess.phase = YyPhase::Joined;

        let xml = r#"<msg><txt data="YY测试弹幕" /></msg>"#;
        let ucs2: Vec<u8> = xml.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut chat_block = YyWriter::bare();
        chat_block.write_u32(0);
        chat_block.write_u32(0);
        chat_block.write_u32(0xFF0000);
        chat_block.write_u32(14);
        chat_block.write_bytes32(&ucs2);
        chat_block.write_u32(0);
        let cb = chat_block.finish();

        let mut text_pkt = YyWriter::packet(TEXT_CHAT_URI);
        text_pkt.write_u32(99);
        text_pkt.write_u32(10);
        text_pkt.write_u32(20);
        text_pkt.write_bytes16(&cb);
        text_pkt.write_str("");
        text_pkt.write_str("");
        text_pkt.write_str("YY粉丝");
        let tp = text_pkt.finish();

        let mut grp = YyWriter::packet(USER_GROUP_MSG);
        grp.write_u64(1);
        grp.write_u64(10);
        grp.write_u32(CHAT_APP_ID);
        grp.write_bytes32(&tp);
        let batch = sess.consume(&grp.finish());
        assert_eq!(batch.events.len(), 1);
        assert_eq!(batch.events[0].sender, "YY粉丝");
        assert_eq!(batch.events[0].text, "YY测试弹幕");
    }
}
