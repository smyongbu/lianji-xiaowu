use anyhow::{ensure, Context, Result};
use qrcode::{Color, EcLevel, QrCode};
use serde_json::{json, Value};
use std::{
    net::SocketAddr,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinSet,
    time::timeout,
};

pub struct Probe {
    listener: TcpListener,
    page: String,
    confirm: String,
}
impl Probe {
    pub fn new(listener: TcpListener) -> Self {
        let secret = || format!("/{}", hex::encode(rand::random::<[u8; 16]>()));
        Self {
            listener,
            page: secret(),
            confirm: secret(),
        }
    }
    pub fn challenge(&self) -> Result<Value> {
        let url = format!("http://{}{}", self.listener.local_addr()?, self.page);
        let qr = QrCode::with_error_correction_level(url.as_bytes(), EcLevel::M)?;
        let n = qr.width() + 8;
        let modules: Vec<String> = (0..n)
            .map(|y| {
                (0..n)
                    .map(|x| {
                        if (4..n - 4).contains(&x)
                            && (4..n - 4).contains(&y)
                            && qr[(x - 4, y - 4)] == Color::Dark
                        {
                            '1'
                        } else {
                            '0'
                        }
                    })
                    .collect()
            })
            .collect();
        let expires = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64 + 180000;
        Ok(json!({"url":url,"expiresAt":expires,"modules":modules}))
    }
    pub async fn wait(self) -> Result<()> {
        let port = self.listener.local_addr()?.port();
        let mut requests = JoinSet::new();
        let deadline = tokio::time::sleep(Duration::from_secs(180));
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                _=&mut deadline=>return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!("未收到手机确认。请先检查移动数据是否支持 IPv6，再检查 Windows 防火墙和路由器的 TCP {port} 入站规则。")
                ).into()),
                Some(client)=requests.join_next(),if !requests.is_empty()=>if matches!(client,Ok(Ok(Ok(true)))){return Ok(())},
                accepted=self.listener.accept()=>{
                    let (socket,peer)=accepted?;
                    if requests.len()>=8 {continue;}
                    let external=matches!(peer,SocketAddr::V6(v) if crate::platform::external(*v.ip()));
                    requests.spawn(timeout(Duration::from_secs(5),serve(socket,self.page.clone(),self.confirm.clone(),external)));
                }
            }
        }
    }
}
async fn serve(
    mut stream: TcpStream,
    page: String,
    confirm: String,
    external: bool,
) -> Result<bool> {
    let mut buf = [0; 8192];
    let mut len = 0;
    while !buf[..len].ends_with(b"\r\n\r\n") {
        let n = stream.read(&mut buf[len..]).await?;
        ensure!(n > 0, "请求无效");
        len += n;
    }
    let mut lines = std::str::from_utf8(&buf[..len])?.split("\r\n");
    let request = lines.next().unwrap_or_default();
    let post = request == format!("POST {confirm} HTTP/1.1");
    ensure!(
        post || request == format!("GET {page} HTTP/1.1"),
        "无效地址"
    );
    let mut host = false;
    for line in lines.take_while(|s| !s.is_empty()) {
        let (name, value) = line.split_once(':').context("无效请求")?;
        match name.to_ascii_lowercase().as_str() {
            "host" => {
                ensure!(
                    !host && value.trim().parse::<SocketAddr>()? == stream.local_addr()?,
                    "无效主机"
                );
                host = true;
            }
            "transfer-encoding" => anyhow::bail!("无效请求"),
            "content-length" => ensure!(value.trim() == "0", "无效请求"),
            _ => {}
        }
    }
    ensure!(host, "缺少主机地址");
    let body = if !external {
        "请关闭 Wi-Fi，使用支持 IPv6 的移动网络重新扫码。".to_owned()
    } else if post {
        "验证通过，请回到电脑查看测试结果。".to_owned()
    } else {
        format!(
            r#"请确认这是你在电脑上发起的公网连接测试。<form method="post" action="{confirm}"><button>确认测试</button></form>"#
        )
    };
    let html = format!(
        r#"<!doctype html><html lang="zh-CN"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>联机小屋</title><style>body{{margin:12%;font:18px/1.8 system-ui;color:#292747;background:#f6f5ff}}button{{background:#6253e5;border:none;padding:10px 24px;color:white;font:inherit;border-radius:12px;margin-top:20px}}</style><h2>联机小屋</h2>{body}</html>"#
    );
    stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'\r\n\r\n{html}",html.len()).as_bytes()).await?;
    stream.shutdown().await?;
    Ok(external && post)
}

#[cfg(test)]
mod tests;
