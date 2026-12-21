//! Ported from oheasy `rust/src/muse/noise.rs` at 4017930.
//! MIT License, Copyright (c) 2026 fivetaku. See THIRD_PARTY_NOTICES.md.

use super::MuseError;

pub const PATTERN: &str = "Noise_XX_25519_AESGCM_SHA256";
pub const MAX_MSG: usize = 65535;
const TAG: usize = 16;
pub type ServerKey = [u8; 32];

#[derive(Clone, Copy, Default)]
pub enum Msg1Payload {
    #[default]
    Empty,
    Nonce,
}

pub struct Initiator(snow::HandshakeState);
pub struct Transport(snow::TransportState);

fn handshake(_: snow::Error) -> MuseError {
    MuseError::new("handshake", "Noise XX handshake failed")
}

impl Initiator {
    pub fn start(mode: Msg1Payload) -> Result<(Self, Vec<u8>), MuseError> {
        let builder = snow::Builder::new(PATTERN.parse().map_err(handshake)?);
        let key = builder.generate_keypair().map_err(handshake)?;
        let mut state = builder
            .local_private_key(&key.private)
            .map_err(handshake)?
            .build_initiator()
            .map_err(handshake)?;
        let mut nonce = [0; 34];
        let payload: &[u8] = match mode {
            Msg1Payload::Empty => &[],
            Msg1Payload::Nonce => {
                nonce[..2].copy_from_slice(&[0x0a, 0x20]);
                getrandom::fill(&mut nonce[2..])
                    .map_err(|_| MuseError::new("handshake", "nonce generation failed"))?;
                &nonce
            }
        };
        let mut first = vec![0; 32 + payload.len()];
        let n = state
            .write_message(payload, &mut first)
            .map_err(handshake)?;
        first.truncate(n);
        Ok((Self(state), first))
    }

    /// Check the responder before generating the client's static-key message.
    pub fn finish(
        mut self,
        second: &[u8],
        pin: Option<ServerKey>,
    ) -> Result<(Transport, ServerKey, Vec<u8>), MuseError> {
        if !(96..=MAX_MSG).contains(&second.len()) {
            return Err(MuseError::new("handshake", "invalid Noise msg2 length"));
        }
        self.0
            .read_message(second, &mut vec![0; second.len()])
            .map_err(handshake)?;
        let remote: ServerKey = self
            .0
            .get_remote_static()
            .and_then(|key| key.try_into().ok())
            .ok_or_else(|| MuseError::new("handshake", "missing server key"))?;
        if pin.is_some_and(|expected| expected != remote) {
            return Err(MuseError::new("pin_mismatch", "gateway server key changed"));
        }
        let mut third = vec![0; 64];
        let n = self.0.write_message(&[], &mut third).map_err(handshake)?;
        third.truncate(n);
        let transport = self.0.into_transport_mode().map_err(handshake)?;
        Ok((Transport(transport), remote, third))
    }
}

impl Transport {
    pub fn encrypt(&mut self, plain: &[u8]) -> Result<Vec<u8>, MuseError> {
        if plain.len() > MAX_MSG - TAG {
            return Err(MuseError::new("protocol", "oversized Noise plaintext"));
        }
        let mut out = vec![0; plain.len() + TAG];
        let n = self
            .0
            .write_message(plain, &mut out)
            .map_err(|_| MuseError::new("protocol", "Noise encryption failed"))?;
        out.truncate(n);
        Ok(out)
    }

    /// The gateway drops the entire connection on failure; never retry a nonce.
    pub fn decrypt(&mut self, cipher: &[u8]) -> Result<Vec<u8>, MuseError> {
        if !(TAG..=MAX_MSG).contains(&cipher.len()) {
            return Err(MuseError::new("decrypt", "invalid Noise ciphertext length"));
        }
        let mut out = vec![0; cipher.len()];
        let n = self
            .0
            .read_message(cipher, &mut out)
            .map_err(|_| MuseError::new("decrypt", "Noise decryption failed"))?;
        out.truncate(n);
        Ok(out)
    }
}
