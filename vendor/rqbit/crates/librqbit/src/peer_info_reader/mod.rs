// Modified for Peregrine Falcon. See ../../../../PEREGRINE.md.
use std::{net::SocketAddr, sync::Arc, time::Duration};

use anyhow::Context;
use bencode::from_bytes;
use buffers::{ByteBuf, ByteBufOwned};
use bytes::Bytes;
use librqbit_core::{
    constants::CHUNK_SIZE,
    hash_id::Id20,
    lengths::{ChunkInfo, last_element_size},
    torrent_metainfo::TorrentMetaV1Info,
};
use parking_lot::{Mutex, RwLock};
use peer_binary_protocol::{
    Handshake, Message,
    extended::{
        ExtendedMessage,
        handshake::ExtendedHandshake,
        ut_metadata::{UtMetadata, UtMetadataData},
    },
};
use sha1w::{ISha1, Sha1};
use tokio::sync::{Notify, mpsc::UnboundedSender};
use tracing::trace;

use crate::{
    dht_utils::PeerTry,
    peer_connection::{
        PeerConnection, PeerConnectionHandler, PeerConnectionOptions, WriterRequest,
    },
    spawn_utils::BlockingSpawner,
    stream_connect::{ConnectStep, ConnectionKind, StreamConnector},
};

pub(crate) async fn read_metainfo_from_peer(
    addr: SocketAddr,
    peer_id: Id20,
    info_hash: Id20,
    peer_connection_options: Option<PeerConnectionOptions>,
    spawner: BlockingSpawner,
    connector: Arc<StreamConnector>,
    client_name_and_version: String,
    peer_try: Option<Arc<PeerTry>>,
) -> anyhow::Result<TorrentAndInfoBytes> {
    let (result_tx, mut result_rx) = tokio::sync::oneshot::channel::<
        Result<(TorrentMetaV1Info<ByteBufOwned>, ByteBufOwned), bencode::DeserializeError>,
    >();
    let (writer_tx, writer_rx) = tokio::sync::mpsc::unbounded_channel::<WriterRequest>();
    let progress = Arc::new(Notify::new());
    let idle = peer_connection_options
        .and_then(|p| p.read_write_timeout)
        .unwrap_or_else(|| Duration::from_secs(10));
    let handler = Handler {
        progress: progress.clone(),
        addr,
        info_hash,
        writer_tx,
        result_tx: Mutex::new(Some(result_tx)),
        locked: RwLock::new(None),
        client_name_and_version,
        peer_try: peer_try.clone(),
    };
    let connection = PeerConnection::new(
        addr,
        info_hash,
        peer_id,
        handler,
        peer_connection_options,
        spawner,
        connector,
    );

    let (_, brx) = tokio::sync::broadcast::channel(1);
    let connection_runner = async move { connection.manage_peer_outgoing(writer_rx, brx).await };
    tokio::pin!(connection_runner);
    // Connect and encryption negotiation have their own timeouts. Once connected,
    // only handshake progress or a new metadata block can extend the idle deadline.
    let mut connected = false;
    let outcome = loop {
        tokio::select! {
            biased;
            result = &mut result_rx => return Ok(result??),
            outcome = &mut connection_runner => {
                // The reader may deliver the verified final block and hit EOF in one poll.
                if let Ok(result) = result_rx.try_recv() {
                    return Ok(result?);
                }
                break outcome;
            }
            _ = progress.notified() => connected = true,
            _ = tokio::time::sleep(idle), if connected => {
                break Err(crate::Error::Timeout("waiting for metadata progress"));
            }
        }
    };
    if let (Err(e), Some(t)) = (&outcome, &peer_try) {
        t.on_error(e);
    }
    outcome?;
    anyhow::bail!("connection runner completed first")
}

#[derive(Default)]
struct HandlerLocked {
    metadata_size: u32,
    total_pieces: usize,
    next_request: usize,
    received: usize,
    buffer: Vec<u8>,
    received_pieces: Vec<bool>,
}

impl HandlerLocked {
    fn new(metadata_size: u32) -> anyhow::Result<Self> {
        if metadata_size == 0 || metadata_size > 10 * 1024 * 1024 {
            anyhow::bail!("invalid metadata size {}", metadata_size);
        }
        let buffer = vec![0u8; metadata_size as usize];
        let total_pieces: usize = (metadata_size as u64)
            .div_ceil(CHUNK_SIZE as u64)
            .try_into()?;
        let received_pieces = vec![false; total_pieces];
        Ok(Self {
            metadata_size,
            next_request: 0,
            received: 0,
            received_pieces,
            buffer,
            total_pieces,
        })
    }
    fn request_one(&mut self, tx: &UnboundedSender<WriterRequest>) -> anyhow::Result<()> {
        if self.next_request < self.total_pieces {
            let piece = self.next_request.try_into()?;
            tx.send(WriterRequest::Message(Message::Extended(
                ExtendedMessage::UtMetadata(UtMetadata::Request(piece)),
            )))?;
            self.next_request += 1;
        }
        Ok(())
    }
    fn piece_size(&self, index: u32) -> usize {
        if index as usize == self.total_pieces - 1 {
            last_element_size(self.metadata_size as u64, CHUNK_SIZE as u64)
                .try_into()
                .unwrap()
        } else {
            CHUNK_SIZE as usize
        }
    }
    fn record_piece(
        &mut self,
        d: &UtMetadataData<ByteBuf>,
        info_hash: &Id20,
    ) -> anyhow::Result<bool> {
        let piece = d.piece();
        if d.total_size() != self.metadata_size {
            anyhow::bail!("metadata size changed");
        }
        if piece as usize >= self.next_request {
            anyhow::bail!("unrequested metadata piece");
        }
        let offset = (piece * CHUNK_SIZE) as usize;
        let size = self.piece_size(piece);
        if d.len() != size {
            anyhow::bail!(
                "expected length of piece {} to be {}, but got {}",
                piece,
                size,
                d.len()
            );
        }
        if self.received_pieces[piece as usize] {
            anyhow::bail!("already received piece {}", piece);
        }
        d.copy_to_slice(&mut self.buffer[offset..offset + d.len()]);
        self.received_pieces[piece as usize] = true;
        self.received += 1;

        if self.received == self.total_pieces {
            // check metadata
            let mut hash = Sha1::new();
            hash.update(&self.buffer);
            if hash.finish() != info_hash.0 {
                anyhow::bail!("info checksum invalid");
            }
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

pub type TorrentAndInfoBytes = (TorrentMetaV1Info<ByteBufOwned>, ByteBufOwned);

struct Handler {
    progress: Arc<Notify>,
    addr: SocketAddr,
    info_hash: Id20,
    writer_tx: UnboundedSender<WriterRequest>,
    result_tx: Mutex<
        Option<
            tokio::sync::oneshot::Sender<Result<TorrentAndInfoBytes, bencode::DeserializeError>>,
        >,
    >,
    locked: RwLock<Option<HandlerLocked>>,
    client_name_and_version: String,
    peer_try: Option<Arc<PeerTry>>,
}

impl PeerConnectionHandler for Handler {
    fn on_connected(&self, _connection_time: Duration) {
        self.progress.notify_one();
    }

    fn on_connect_step(&self, kind: ConnectionKind, step: ConnectStep) {
        if let Some(t) = &self.peer_try {
            t.on_connect_step(kind, step);
        }
    }

    fn should_send_bitfield(&self) -> bool {
        false
    }

    fn serialize_bitfield_message_to_buf(&self, _buf: &mut [u8]) -> anyhow::Result<usize> {
        Ok(0)
    }

    fn on_handshake(&self, handshake: Handshake, _kind: ConnectionKind) -> anyhow::Result<()> {
        if let Some(t) = &self.peer_try {
            t.on_handshake();
        }
        if !handshake.supports_extended() {
            anyhow::bail!(
                "this peer does not support extended handshaking, which is a prerequisite to download metadata"
            )
        }
        self.progress.notify_one();
        Ok(())
    }

    async fn on_received_message(&self, msg: Message<'_>) -> anyhow::Result<()> {
        trace!("{}: received message: {:?}", self.addr, msg);

        if matches!(
            msg,
            Message::Extended(ExtendedMessage::UtMetadata(UtMetadata::Reject(_)))
        ) {
            anyhow::bail!("peer rejected a metadata request");
        }
        if let Message::Extended(ExtendedMessage::UtMetadata(UtMetadata::Data(utdata))) = msg {
            let mut locked = self.locked.write();
            let state = locked
                .as_mut()
                .context("metadata piece before the extended handshake")?;
            let piece_ready = state.record_piece(&utdata, &self.info_hash)?;
            self.progress.notify_one();
            state.request_one(&self.writer_tx)?;
            if piece_ready {
                let buf = Bytes::from(std::mem::take(&mut state.buffer));
                *locked = None;
                drop(locked);
                let info = from_bytes::<TorrentMetaV1Info<ByteBuf>>(&buf)
                    .map(|i| {
                        use clone_to_owned::CloneToOwned;
                        i.clone_to_owned(Some(&buf))
                    })
                    .map_err(|e| {
                        trace!("error deserializing TorrentMetaV1Info: {e:#}");
                        e.into_kind()
                    })
                    .map(|i| (i, ByteBufOwned(buf)));

                self.result_tx
                    .lock()
                    .take()
                    .ok_or_else(|| anyhow::anyhow!("oneshot is consumed"))?
                    .send(info)
                    .map_err(|_| {
                        anyhow::anyhow!("torrent info deserialized, but consumer closed")
                    })?;
            }
        }
        Ok(())
    }

    fn on_uploaded_bytes(&self, _bytes: u32) {}

    fn read_chunk(&self, _chunk: &ChunkInfo, _buf: &mut [u8]) -> anyhow::Result<()> {
        anyhow::bail!("the peer is not supposed to be requesting chunks")
    }

    fn on_extended_handshake(
        &self,
        extended_handshake: &ExtendedHandshake<ByteBuf>,
    ) -> anyhow::Result<()> {
        if extended_handshake.m.ut_metadata == Some(0) {
            anyhow::bail!("peer disabled ut_metadata");
        }
        // An update to the peer's extension map must not request pieces twice.
        if self.locked.read().is_some() {
            return Ok(());
        }
        let metadata_size = match extended_handshake.metadata_size {
            Some(0) => anyhow::bail!("peer gave a metadata_size of 0"),
            Some(metadata_size) => metadata_size,
            // A later handshake may supply the missing field. Do not count
            // partial announcements as progress or extend the idle deadline.
            None => return Ok(()),
        };

        if extended_handshake.m.ut_metadata.is_none() {
            return Ok(());
        }

        let mut inner = HandlerLocked::new(metadata_size)?;
        self.writer_tx
            .send(WriterRequest::Message(Message::Unchoke))?;
        self.writer_tx
            .send(WriterRequest::Message(Message::Interested))?;

        // Keep at most eight BEP 9 requests outstanding. Every accepted block
        // opens another slot, even when the peer answers out of order.
        let window = extended_handshake.reqq.unwrap_or(8).clamp(1, 8);
        for _ in 0..window {
            inner.request_one(&self.writer_tx)?;
        }
        self.locked.write().replace(inner);
        self.progress.notify_one();
        Ok(())
    }

    fn should_transmit_have(&self, _id: librqbit_core::lengths::ValidPieceIndex) -> bool {
        false
    }

    fn client_name_and_version(&self) -> &str {
        &self.client_name_and_version
    }
}

#[cfg(test)]
mod tests {
    use buffers::ByteBuf;
    use librqbit_core::hash_id::Id20;
    use parking_lot::{Mutex, RwLock};
    use peer_binary_protocol::{
        Message,
        extended::{
            ExtendedMessage, PeerExtendedMessageIds,
            handshake::ExtendedHandshake,
            ut_metadata::{UtMetadata, UtMetadataData},
        },
    };

    use super::Handler;
    use crate::peer_connection::{PeerConnectionHandler, WriterRequest};

    fn handler() -> (Handler, tokio::sync::mpsc::UnboundedReceiver<WriterRequest>) {
        let (writer_tx, writer_rx) = tokio::sync::mpsc::unbounded_channel();
        let (result_tx, _result_rx) = tokio::sync::oneshot::channel();
        let handler = Handler {
            progress: Default::default(),
            addr: "198.51.100.4:6881".parse().unwrap(),
            info_hash: Id20::new([7; 20]),
            writer_tx,
            result_tx: Mutex::new(Some(result_tx)),
            locked: RwLock::new(None),
            client_name_and_version: "test".to_owned(),
            peer_try: None,
        };
        (handler, writer_rx)
    }

    fn data(piece: u32) -> Message<'static> {
        Message::Extended(ExtendedMessage::UtMetadata(UtMetadata::Data(
            UtMetadataData::from_bytes(piece, 100, ByteBuf(&[0u8; 100])),
        )))
    }

    fn extended_handshake(size: u32) -> ExtendedHandshake<ByteBuf<'static>> {
        ExtendedHandshake {
            metadata_size: Some(size),
            m: PeerExtendedMessageIds {
                ut_metadata: Some(3),
                ut_pex: None,
            },
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn a_metadata_piece_before_the_extended_handshake_is_an_error() {
        let (h, _rx) = handler();
        let err = h.on_received_message(data(0)).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("before the extended handshake"),
            "{err:#}"
        );
    }

    #[test]
    fn a_second_extended_handshake_asks_for_nothing_more() {
        let (h, mut rx) = handler();
        h.on_extended_handshake(&extended_handshake(100)).unwrap();
        let mut sent = 0;
        while rx.try_recv().is_ok() {
            sent += 1;
        }
        // Unchoke, Interested, and the one piece.
        assert_eq!(sent, 3);
        h.on_extended_handshake(&extended_handshake(20_000_000))
            .unwrap();
        assert!(rx.try_recv().is_err());
        assert_eq!(h.locked.read().as_ref().unwrap().metadata_size, 100);
    }

    #[test]
    fn a_metadata_size_of_0_is_an_error() {
        let (h, _rx) = handler();
        assert!(h.on_extended_handshake(&extended_handshake(0)).is_err());
    }

    #[test]
    fn oversized_or_disabled_metadata_sends_no_requests() {
        let (h, mut rx) = handler();
        let mut handshake = extended_handshake(10 * 1024 * 1024 + 1);
        assert!(h.on_extended_handshake(&handshake).is_err());
        handshake.metadata_size = Some(100);
        handshake.m.ut_metadata = Some(0);
        assert!(h.on_extended_handshake(&handshake).is_err());
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn metadata_checks_the_peer_window_and_total_size_even_on_full_blocks() {
        use librqbit_core::constants::CHUNK_SIZE;
        let (h, mut rx) = handler();
        let size = 3 * CHUNK_SIZE;
        let mut handshake = extended_handshake(size);
        handshake.reqq = Some(1);
        h.on_extended_handshake(&handshake).unwrap();
        // Unchoke, Interested, and only request 0.
        assert_eq!(rx.len(), 3);
        while rx.try_recv().is_ok() {}
        let block = |piece, total| {
            Message::Extended(ExtendedMessage::UtMetadata(UtMetadata::Data(
                UtMetadataData::from_bytes(piece, total, ByteBuf(&[0; CHUNK_SIZE as usize])),
            )))
        };
        // These blocks have valid individual lengths and still must be rejected.
        assert!(h.on_received_message(block(1, size)).await.is_err());
        assert!(h.on_received_message(block(0, size + 1)).await.is_err());
        assert!(rx.try_recv().is_err());
        h.on_received_message(block(0, size)).await.unwrap();
        assert_eq!(rx.len(), 1);
        assert!(h.on_received_message(block(0, size)).await.is_err());
        let reject = Message::Extended(ExtendedMessage::UtMetadata(UtMetadata::Reject(1)));
        assert!(h.on_received_message(reject).await.is_err());
        assert_eq!(rx.len(), 1);
    }
}
