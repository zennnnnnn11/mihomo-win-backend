//! Bounded RFC 1035 messages for the single localhost. IN A question.

pub(super) const UDP_MAX: usize = 512;
pub(super) const TCP_MAX: usize = 4096;
const HEADER: usize = 12;
const QUESTION: &[u8; 15] = b"\x09localhost\x00\x00\x01\x00\x01";

pub(super) fn query(txid: u16) -> [u8; HEADER + QUESTION.len()] {
    let mut packet = [0; HEADER + QUESTION.len()];
    packet[..2].copy_from_slice(&txid.to_be_bytes());
    packet[2] = 1; // RD
    packet[5] = 1; // QDCOUNT
    packet[HEADER..].copy_from_slice(QUESTION);
    packet
}

pub(super) fn valid(packet: &[u8], txid: u16, limit: usize) -> bool {
    packet.len() <= limit && Reader { packet, pos: 0 }.response(txid) == Some(true)
}

#[derive(Clone, Copy)]
struct Reader<'a> {
    packet: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let bytes = self.packet.get(self.pos..self.pos + len)?;
        self.pos += len;
        Some(bytes)
    }

    fn word(&mut self) -> Option<u16> {
        Some(u16::from_be_bytes(self.take(2)?.try_into().ok()?))
    }

    // Consume one name, keeping the wire position after the first pointer.
    // Only a single label can match. Pointers must go to an earlier name,
    // never the header, and the expanded wire name must fit in 255 octets.
    fn name(&mut self) -> Option<bool> {
        let mut cursor = *self;
        let mut before = self.pos;
        let mut hops = 0;
        let mut expanded = 1;
        let mut localhost = false;
        loop {
            let tag = cursor.take(1)?[0];
            match tag {
                0 => {
                    if hops == 0 {
                        self.pos = cursor.pos;
                    }
                    return Some(localhost);
                }
                1..=63 => {
                    let label = cursor.take(usize::from(tag))?;
                    localhost = expanded == 1 && label.eq_ignore_ascii_case(b"localhost");
                    expanded += 1 + label.len();
                    if expanded > 255 {
                        return None;
                    }
                }
                192..=255 => {
                    let offset = u16::from_be_bytes([tag & 0x3f, cursor.take(1)?[0]]);
                    let target = usize::from(offset);
                    if hops == 16 || !(HEADER..before).contains(&target) {
                        return None;
                    }
                    if hops == 0 {
                        self.pos = cursor.pos;
                    }
                    hops += 1;
                    before = target;
                    cursor.pos = target;
                }
                _ => return None,
            }
        }
    }

    fn response(mut self, txid: u16) -> Option<bool> {
        if self.word()? != txid {
            return None;
        }
        let flags = self.word()?;
        // Standard response, no truncation, reserved Z bit or error code.
        if flags & 0xfa4f != 0x8000 || self.word()? != 1 {
            return None;
        }
        let answers = usize::from(self.word()?);
        let authority = usize::from(self.word()?);
        let additional = usize::from(self.word()?);
        if answers == 0 || !self.name()? || self.word()? != 1 || self.word()? != 1 {
            return None;
        }

        let mut found = false;
        for index in 0..answers + authority + additional {
            let localhost = self.name()?;
            let kind = self.word()?;
            let class = self.word()?;
            let ttl = self.take(4)?;
            let len = usize::from(self.word()?);
            let data = self.take(len)?;
            if kind == 41 && ttl[0] != 0 {
                return None; // EDNS extended RCODE
            }
            if kind == 1 && class == 1 {
                if data.len() != 4 || (localhost && data[0] != 127) {
                    return None;
                }
                if index < answers {
                    if data[0] != 127 {
                        return None;
                    }
                    found |= localhost && data == [127, 0, 0, 1];
                }
            }
        }
        Some(found && self.pos == self.packet.len())
    }
}
