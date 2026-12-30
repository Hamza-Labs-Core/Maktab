#![forbid(unsafe_code)]

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc6455_accept_and_header_validation() {
        let request = axum::http::Request::builder()
            .header("upgrade", "WebSocket")
            .header("connection", "keep-alive, Upgrade")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-protocol", "maktab.live.v1")
            .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
            .body(axum::body::Body::empty())
            .unwrap();
        let mut req = request;
        assert_eq!(
            handshake(&req).unwrap().accept,
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
        req.headers_mut()
            .append("sec-websocket-key", "bad".parse().unwrap());
        assert!(handshake(&req).is_none());
        req.headers_mut()
            .insert("sec-websocket-key", "YQ==".parse().unwrap());
        assert!(handshake(&req).is_none());
    }

    #[tokio::test]
    async fn interleaved_ping_does_not_drop_fragmented_message() {
        let mut stream = &[
            0x01,
            0x81,
            1,
            2,
            3,
            4,
            b'a' ^ 1,
            0x89,
            0x81,
            1,
            2,
            3,
            4,
            9,
            0x80,
            0x81,
            0,
            0,
            0,
            0,
            b'b',
        ][..];
        let mut decoder = Decoder::default();
        assert_eq!(decoder.read(&mut stream).await.unwrap(), Frame(9, vec![8]));
        assert_eq!(
            decoder.read(&mut stream).await.unwrap(),
            Frame(1, b"ab".to_vec())
        );
        let mut bytes = Vec::new();
        Frame(10, vec![8]).write(&mut bytes).await.unwrap();
        assert_eq!(bytes, [0x8a, 1, 8]);
        for code in [1000u16, 4001, 4002, 4003] {
            let mut bytes = Vec::new();
            Frame::close(code).write(&mut bytes).await.unwrap();
            assert_eq!(&bytes[..2], &[0x88, 2]);
            assert_eq!(bytes[2..4], code.to_be_bytes());
        }
    }

    #[tokio::test]
    async fn invalid_headers_are_refused_before_allocating_or_reading_payloads() {
        for mut bytes in [
            &[0x82, 0][..],
            &[0x09, 0x80],
            &[0xc2, 0x80],
            &[0x80, 0x80],
            &[0x88, 0x81, 0, 0, 0, 0, 0],
            &[0x89, 0xfe, 0, 126],
            &[0x82, 0xfe, 0, 1],
            &[0x82, 0xff, 0, 0, 0, 0, 0, 16, 0, 37],
            &[0x81, 0x81, 0, 0, 0, 0, 0xff],
        ] {
            assert!(matches!(
                Decoder::default().read(&mut bytes).await,
                Err(1002 | 1007 | 1009)
            ));
        }
    }
}
