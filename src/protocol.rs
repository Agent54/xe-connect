use anyhow::Result;
use iroh::endpoint::{RecvStream, SendStream};
use serde::{Deserialize, Serialize};

pub(crate) use xe_connect_core::protocol::{ALPN, Operation, Reply, Scheme};
use xe_connect_core::protocol::{FRAME_HEADER, decode_frame, encode_frame, frame_length};

pub(crate) async fn write<T: Serialize>(stream: &mut SendStream, value: &T) -> Result<()> {
    stream.write_all(&encode_frame(value)?).await?;
    Ok(())
}

pub(crate) async fn read<T: for<'de> Deserialize<'de>>(stream: &mut RecvStream) -> Result<T> {
    let mut header = [0; FRAME_HEADER];
    stream.read_exact(&mut header).await?;
    let mut bytes = vec![0; frame_length(header)?];
    stream.read_exact(&mut bytes).await?;
    decode_frame(&bytes)
}
