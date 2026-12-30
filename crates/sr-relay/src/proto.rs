use thiserror::Error;

#[derive(Debug, Error)]
pub enum ProtoError {
    #[error("truncated protobuf input")]
    Truncated,
    #[error("varint overflow")]
    VarintOverflow,
    #[error("unsupported wire type {0}")]
    UnsupportedWireType(u8),
    #[error("unexpected rendezvous message field {0}")]
    UnexpectedMessage(u32),
    #[error("invalid utf-8 in protobuf string")]
    InvalidUtf8,
}

fn write_varint(mut v: u64, out: &mut Vec<u8>) {
    loop {
        let mut byte = (v & 0x7F) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            break;
        }
    }
}

fn write_tag(field: u32, wire_type: u8, out: &mut Vec<u8>) {
    write_varint(((field as u64) << 3) | (wire_type as u64), out);
}

fn write_bytes(field: u32, data: &[u8], out: &mut Vec<u8>) {
    if data.is_empty() {
        return;
    }
    write_tag(field, 2, out);
    write_varint(data.len() as u64, out);
    out.extend_from_slice(data);
}

fn write_string(field: u32, s: &str, out: &mut Vec<u8>) {
    write_bytes(field, s.as_bytes(), out);
}

fn write_varint_field(field: u32, v: u64, out: &mut Vec<u8>) {
    if v == 0 {
        return;
    }
    write_tag(field, 0, out);
    write_varint(v, out);
}

fn write_len_delimited_msg(field: u32, msg: &[u8], out: &mut Vec<u8>) {
    write_tag(field, 2, out);
    write_varint(msg.len() as u64, out);
    out.extend_from_slice(msg);
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.buf.len()
    }

    fn read_varint(&mut self) -> Result<u64, ProtoError> {
        let mut out = 0u64;
        let mut shift = 0u32;
        loop {
            if self.pos >= self.buf.len() {
                return Err(ProtoError::Truncated);
            }
            let b = self.buf[self.pos];
            self.pos += 1;
            if shift >= 64 {
                return Err(ProtoError::VarintOverflow);
            }
            out |= ((b & 0x7F) as u64) << shift;
            if (b & 0x80) == 0 {
                return Ok(out);
            }
            shift += 7;
        }
    }

    fn read_tag(&mut self) -> Result<(u32, u8), ProtoError> {
        let tag = self.read_varint()?;
        Ok(((tag >> 3) as u32, (tag & 0x7) as u8))
    }

    fn read_bytes(&mut self) -> Result<&'a [u8], ProtoError> {
        let len = self.read_varint()? as usize;
        let end = self.pos.checked_add(len).ok_or(ProtoError::Truncated)?;
        if end > self.buf.len() {
            return Err(ProtoError::Truncated);
        }
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn skip(&mut self, wire_type: u8) -> Result<(), ProtoError> {
        match wire_type {
            0 => {
                let _ = self.read_varint()?;
                Ok(())
            }
            1 => {
                let end = self.pos.checked_add(8).ok_or(ProtoError::Truncated)?;
                if end > self.buf.len() {
                    return Err(ProtoError::Truncated);
                }
                self.pos = end;
                Ok(())
            }
            2 => {
                let _ = self.read_bytes()?;
                Ok(())
            }
            5 => {
                let end = self.pos.checked_add(4).ok_or(ProtoError::Truncated)?;
                if end > self.buf.len() {
                    return Err(ProtoError::Truncated);
                }
                self.pos = end;
                Ok(())
            }
            other => Err(ProtoError::UnsupportedWireType(other)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegisterPeer {
    pub id: String,
    pub serial: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegisterPeerResponse {
    pub request_pk: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegisterPk {
    pub id: String,
    pub uuid: Vec<u8>,
    pub pk: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegisterPkResult {
    Ok,
    UuidMismatch,
    IdExists,
    TooFrequent,
    InvalidIdFormat,
    NotSupport,
    ServerError,
    NotDeployed,
    Unknown(u64),
}

impl From<u64> for RegisterPkResult {
    fn from(v: u64) -> Self {
        match v {
            0 => Self::Ok,
            2 => Self::UuidMismatch,
            3 => Self::IdExists,
            4 => Self::TooFrequent,
            5 => Self::InvalidIdFormat,
            6 => Self::NotSupport,
            7 => Self::ServerError,
            8 => Self::NotDeployed,
            other => Self::Unknown(other),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegisterPkResponse {
    pub result: RegisterPkResult,
    pub keep_alive: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OnlineRequest {
    pub id: String,
    pub peers: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OnlineResponse {
    pub states: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestRelay {
    pub id: String,
    pub uuid: String,
    pub socket_addr: Vec<u8>,
    pub relay_server: String,
    pub secure: bool,
    pub licence_key: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelayResponse {
    pub socket_addr: Vec<u8>,
    pub uuid: String,
    pub relay_server: String,
    pub id: String,
    pub refuse_reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RendezvousMessage {
    RegisterPeer(RegisterPeer),
    RegisterPeerResponse(RegisterPeerResponse),
    RegisterPk(RegisterPk),
    RegisterPkResponse(RegisterPkResponse),
    RequestRelay(RequestRelay),
    RelayResponse(RelayResponse),
    OnlineRequest(OnlineRequest),
    OnlineResponse(OnlineResponse),
}

impl RendezvousMessage {
    pub fn encode(&self) -> Vec<u8> {
        let mut inner = Vec::new();
        let mut out = Vec::new();
        match self {
            Self::RegisterPeer(m) => {
                write_string(1, &m.id, &mut inner);
                write_varint_field(2, m.serial as u64, &mut inner);
                write_len_delimited_msg(6, &inner, &mut out);
            }
            Self::RegisterPeerResponse(m) => {
                write_varint_field(2, m.request_pk as u64, &mut inner);
                write_len_delimited_msg(7, &inner, &mut out);
            }
            Self::RegisterPk(m) => {
                write_string(1, &m.id, &mut inner);
                write_bytes(2, &m.uuid, &mut inner);
                write_bytes(3, &m.pk, &mut inner);
                write_len_delimited_msg(15, &inner, &mut out);
            }
            Self::RegisterPkResponse(m) => {
                let code = match m.result {
                    RegisterPkResult::Ok => 0,
                    RegisterPkResult::UuidMismatch => 2,
                    RegisterPkResult::IdExists => 3,
                    RegisterPkResult::TooFrequent => 4,
                    RegisterPkResult::InvalidIdFormat => 5,
                    RegisterPkResult::NotSupport => 6,
                    RegisterPkResult::ServerError => 7,
                    RegisterPkResult::NotDeployed => 8,
                    RegisterPkResult::Unknown(v) => v,
                };
                write_varint_field(1, code, &mut inner);
                write_varint_field(2, m.keep_alive as u64, &mut inner);
                write_len_delimited_msg(16, &inner, &mut out);
            }
            Self::RequestRelay(m) => {
                write_string(1, &m.id, &mut inner);
                write_string(2, &m.uuid, &mut inner);
                write_bytes(3, &m.socket_addr, &mut inner);
                write_string(4, &m.relay_server, &mut inner);
                write_varint_field(5, m.secure as u64, &mut inner);
                write_string(6, &m.licence_key, &mut inner);
                write_len_delimited_msg(18, &inner, &mut out);
            }
            Self::RelayResponse(m) => {
                write_bytes(1, &m.socket_addr, &mut inner);
                write_string(2, &m.uuid, &mut inner);
                write_string(3, &m.relay_server, &mut inner);
                write_string(4, &m.id, &mut inner);
                write_string(6, &m.refuse_reason, &mut inner);
                write_len_delimited_msg(19, &inner, &mut out);
            }
            Self::OnlineRequest(m) => {
                write_string(1, &m.id, &mut inner);
                for peer in &m.peers {
                    write_string(2, peer, &mut inner);
                }
                write_len_delimited_msg(23, &inner, &mut out);
            }
            Self::OnlineResponse(m) => {
                write_bytes(1, &m.states, &mut inner);
                write_len_delimited_msg(24, &inner, &mut out);
            }
        }
        out
    }

    pub fn decode(buf: &[u8]) -> Result<Self, ProtoError> {
        let mut r = Reader::new(buf);
        while !r.is_eof() {
            let (field, wt) = r.read_tag()?;
            if wt != 2 {
                r.skip(wt)?;
                continue;
            }
            let body = r.read_bytes()?;
            let mut mr = Reader::new(body);
            match field {
                6 => {
                    let mut id = String::new();
                    let mut serial = 0i32;
                    while !mr.is_eof() {
                        let (f, w) = mr.read_tag()?;
                        match (f, w) {
                            (1, 2) => {
                                id = std::str::from_utf8(mr.read_bytes()?)
                                    .map_err(|_| ProtoError::InvalidUtf8)?
                                    .to_owned();
                            }
                            (2, 0) => serial = mr.read_varint()? as i32,
                            _ => mr.skip(w)?,
                        }
                    }
                    return Ok(Self::RegisterPeer(RegisterPeer { id, serial }));
                }
                7 => {
                    let mut request_pk = false;
                    while !mr.is_eof() {
                        let (f, w) = mr.read_tag()?;
                        if f == 2 && w == 0 {
                            request_pk = mr.read_varint()? != 0;
                        } else {
                            mr.skip(w)?;
                        }
                    }
                    return Ok(Self::RegisterPeerResponse(RegisterPeerResponse {
                        request_pk,
                    }));
                }
                15 => {
                    let mut id = String::new();
                    let mut uuid = Vec::new();
                    let mut pk = Vec::new();
                    while !mr.is_eof() {
                        let (f, w) = mr.read_tag()?;
                        match (f, w) {
                            (1, 2) => {
                                id = std::str::from_utf8(mr.read_bytes()?)
                                    .map_err(|_| ProtoError::InvalidUtf8)?
                                    .to_owned();
                            }
                            (2, 2) => uuid = mr.read_bytes()?.to_vec(),
                            (3, 2) => pk = mr.read_bytes()?.to_vec(),
                            _ => mr.skip(w)?,
                        }
                    }
                    return Ok(Self::RegisterPk(RegisterPk { id, uuid, pk }));
                }
                16 => {
                    let mut result = RegisterPkResult::Ok;
                    let mut keep_alive = 0i32;
                    while !mr.is_eof() {
                        let (f, w) = mr.read_tag()?;
                        match (f, w) {
                            (1, 0) => result = RegisterPkResult::from(mr.read_varint()?),
                            (2, 0) => keep_alive = mr.read_varint()? as i32,
                            _ => mr.skip(w)?,
                        }
                    }
                    return Ok(Self::RegisterPkResponse(RegisterPkResponse {
                        result,
                        keep_alive,
                    }));
                }
                18 => {
                    let mut m = RequestRelay {
                        id: String::new(),
                        uuid: String::new(),
                        socket_addr: Vec::new(),
                        relay_server: String::new(),
                        secure: false,
                        licence_key: String::new(),
                    };
                    while !mr.is_eof() {
                        let (f, w) = mr.read_tag()?;
                        match (f, w) {
                            (1, 2) => {
                                m.id = std::str::from_utf8(mr.read_bytes()?)
                                    .map_err(|_| ProtoError::InvalidUtf8)?
                                    .to_owned();
                            }
                            (2, 2) => {
                                m.uuid = std::str::from_utf8(mr.read_bytes()?)
                                    .map_err(|_| ProtoError::InvalidUtf8)?
                                    .to_owned();
                            }
                            (3, 2) => m.socket_addr = mr.read_bytes()?.to_vec(),
                            (4, 2) => {
                                m.relay_server = std::str::from_utf8(mr.read_bytes()?)
                                    .map_err(|_| ProtoError::InvalidUtf8)?
                                    .to_owned();
                            }
                            (5, 0) => m.secure = mr.read_varint()? != 0,
                            (6, 2) => {
                                m.licence_key = std::str::from_utf8(mr.read_bytes()?)
                                    .map_err(|_| ProtoError::InvalidUtf8)?
                                    .to_owned();
                            }
                            _ => mr.skip(w)?,
                        }
                    }
                    return Ok(Self::RequestRelay(m));
                }
                19 => {
                    let mut m = RelayResponse {
                        socket_addr: Vec::new(),
                        uuid: String::new(),
                        relay_server: String::new(),
                        id: String::new(),
                        refuse_reason: String::new(),
                    };
                    while !mr.is_eof() {
                        let (f, w) = mr.read_tag()?;
                        match (f, w) {
                            (1, 2) => m.socket_addr = mr.read_bytes()?.to_vec(),
                            (2, 2) => {
                                m.uuid = std::str::from_utf8(mr.read_bytes()?)
                                    .map_err(|_| ProtoError::InvalidUtf8)?
                                    .to_owned();
                            }
                            (3, 2) => {
                                m.relay_server = std::str::from_utf8(mr.read_bytes()?)
                                    .map_err(|_| ProtoError::InvalidUtf8)?
                                    .to_owned();
                            }
                            (4, 2) => {
                                m.id = std::str::from_utf8(mr.read_bytes()?)
                                    .map_err(|_| ProtoError::InvalidUtf8)?
                                    .to_owned();
                            }
                            (6, 2) => {
                                m.refuse_reason = std::str::from_utf8(mr.read_bytes()?)
                                    .map_err(|_| ProtoError::InvalidUtf8)?
                                    .to_owned();
                            }
                            _ => mr.skip(w)?,
                        }
                    }
                    return Ok(Self::RelayResponse(m));
                }
                23 => {
                    let mut id = String::new();
                    let mut peers = Vec::new();
                    while !mr.is_eof() {
                        let (f, w) = mr.read_tag()?;
                        match (f, w) {
                            (1, 2) => {
                                id = std::str::from_utf8(mr.read_bytes()?)
                                    .map_err(|_| ProtoError::InvalidUtf8)?
                                    .to_owned();
                            }
                            (2, 2) => {
                                peers.push(
                                    std::str::from_utf8(mr.read_bytes()?)
                                        .map_err(|_| ProtoError::InvalidUtf8)?
                                        .to_owned(),
                                );
                            }
                            _ => mr.skip(w)?,
                        }
                    }
                    return Ok(Self::OnlineRequest(OnlineRequest { id, peers }));
                }
                24 => {
                    let mut states = Vec::new();
                    while !mr.is_eof() {
                        let (f, w) = mr.read_tag()?;
                        if f == 1 && w == 2 {
                            states = mr.read_bytes()?.to_vec();
                        } else {
                            mr.skip(w)?;
                        }
                    }
                    return Ok(Self::OnlineResponse(OnlineResponse { states }));
                }
                other => return Err(ProtoError::UnexpectedMessage(other)),
            }
        }
        Err(ProtoError::Truncated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_register_pk_response_and_online_response() {
        let pk_resp = RendezvousMessage::RegisterPkResponse(RegisterPkResponse {
            result: RegisterPkResult::Ok,
            keep_alive: 15_000,
        });
        assert_eq!(RendezvousMessage::decode(&pk_resp.encode()).unwrap(), pk_resp);

        let rpr = RendezvousMessage::RegisterPeerResponse(RegisterPeerResponse {
            request_pk: true,
        });
        assert_eq!(RendezvousMessage::decode(&rpr.encode()).unwrap(), rpr);

        let online = RendezvousMessage::OnlineResponse(OnlineResponse {
            states: vec![0x80],
        });
        assert_eq!(RendezvousMessage::decode(&online.encode()).unwrap(), online);
    }

    #[test]
    fn roundtrip_all_client_and_server_messages() {
        let reg = RendezvousMessage::RegisterPeer(RegisterPeer {
            id: "123456789".into(),
            serial: 7,
        });
        assert_eq!(RendezvousMessage::decode(&reg.encode()).unwrap(), reg);

        let reg_pk = RendezvousMessage::RegisterPk(RegisterPk {
            id: "123456789".into(),
            uuid: vec![1, 2, 3, 4],
            pk: vec![9; 32],
        });
        assert_eq!(RendezvousMessage::decode(&reg_pk.encode()).unwrap(), reg_pk);

        let online_req = RendezvousMessage::OnlineRequest(OnlineRequest {
            id: "123456789".into(),
            peers: vec!["peer-a".into(), "peer-b".into()],
        });
        assert_eq!(
            RendezvousMessage::decode(&online_req.encode()).unwrap(),
            online_req
        );

        let rr = RendezvousMessage::RequestRelay(RequestRelay {
            id: "peer".into(),
            uuid: "abc-123".into(),
            socket_addr: vec![1, 2, 3],
            relay_server: "127.0.0.1:21117".into(),
            secure: true,
            licence_key: "key".into(),
        });
        assert_eq!(RendezvousMessage::decode(&rr.encode()).unwrap(), rr);

        let resp = RendezvousMessage::RelayResponse(RelayResponse {
            socket_addr: vec![4, 5, 6],
            uuid: "abc-123".into(),
            relay_server: "127.0.0.1:21117".into(),
            id: "peer".into(),
            refuse_reason: "offline".into(),
        });
        assert_eq!(RendezvousMessage::decode(&resp.encode()).unwrap(), resp);
    }
}
