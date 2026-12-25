use super::*;

async fn exchange(
    probe: &Probe,
    method: &str,
    path: &str,
    external: bool,
) -> Result<(bool, String)> {
    let addr = probe.listener.local_addr()?;
    let mut client = TcpStream::connect(addr).await?;
    let (stream, _) = probe.listener.accept().await?;
    let server = tokio::spawn(serve(
        stream,
        probe.page.clone(),
        probe.confirm.clone(),
        external,
    ));
    client
        .write_all(
            format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Length: 0\r\n\r\n")
                .as_bytes(),
        )
        .await?;
    let mut response = String::new();
    client.read_to_string(&mut response).await?;
    Ok((server.await??, response))
}

#[tokio::test]
async fn challenge_needs_separate_external_confirmation() -> Result<()> {
    let probe = Probe::new(TcpListener::bind((std::net::Ipv6Addr::LOCALHOST, 0)).await?);
    let value = probe.challenge()?;
    assert!(value["url"].as_str().unwrap().ends_with(&probe.page));
    assert!(!value.to_string().contains(&probe.confirm));
    let rows = value["modules"].as_array().unwrap();
    assert!(rows.len() > 32 && rows.iter().all(|r| r.as_str().unwrap().len() == rows.len()));
    let (done, page) = exchange(&probe, "GET", &probe.page, true).await?;
    assert!(!done && page.contains(&probe.confirm));
    let (done, page) = exchange(&probe, "GET", &probe.page, false).await?;
    assert!(!done && !page.contains(&probe.confirm));
    assert!(!exchange(&probe, "POST", &probe.confirm, false).await?.0);
    assert!(exchange(&probe, "POST", &probe.page, true).await.is_err());
    assert!(exchange(&probe, "POST", &probe.confirm, true).await?.0);
    Ok(())
}
