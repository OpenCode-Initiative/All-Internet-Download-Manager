use std::io;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Largest accepted message. It is also the browsers' limit for host responses.
pub const MAX_MESSAGE: usize = 1024 * 1024;

/// Reads a message preceded by its length (u32 in native byte order, as in Native
/// Messaging). Returns `None` if the other side closed before starting a message.
pub async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut length = [0; 4];
    if reader.read(&mut length[..1]).await? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut length[1..]).await?;
    let length = u32::from_ne_bytes(length) as usize;
    if length > MAX_MESSAGE {
        return Err(too_large());
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await?;
    Ok(Some(body))
}

/// Writes a message in the format read by [`read_frame`].
pub async fn write_frame<W: AsyncWrite + Unpin>(writer: &mut W, body: &[u8]) -> io::Result<()> {
    if body.len() > MAX_MESSAGE {
        return Err(too_large());
    }
    let mut frame = Vec::with_capacity(4 + body.len());
    frame.extend_from_slice(&(body.len() as u32).to_ne_bytes());
    frame.extend_from_slice(body);
    writer.write_all(&frame).await?;
    writer.flush().await
}

fn too_large() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "message larger than the 1 MiB limit",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn round_trip_and_clean_end() {
        let mut buffer = Vec::new();
        write_frame(&mut buffer, b"abc").await.unwrap();
        write_frame(&mut buffer, b"").await.unwrap();
        assert_eq!(buffer[..4], 3u32.to_ne_bytes());

        let mut reader = buffer.as_slice();
        assert_eq!(read_frame(&mut reader).await.unwrap().unwrap(), b"abc");
        assert_eq!(read_frame(&mut reader).await.unwrap().unwrap(), b"");
        assert!(read_frame(&mut reader).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn rejects_truncated_and_oversized() {
        let mut partial_body = 3u32.to_ne_bytes().to_vec();
        partial_body.push(b'a');
        for truncated in [&[1u8, 0][..], &partial_body] {
            let error = read_frame(&mut &*truncated).await.unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        }
        let header = (MAX_MESSAGE as u32 + 1).to_ne_bytes();
        let error = read_frame(&mut &header[..]).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        let body = vec![0; MAX_MESSAGE + 1];
        assert!(write_frame(&mut Vec::new(), &body).await.is_err());
    }
}
