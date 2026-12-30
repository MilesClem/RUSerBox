#[cfg(target_os = "linux")]
mod config;
#[cfg(target_os = "linux")]
mod control;
#[cfg(target_os = "linux")]
mod native;
#[cfg(target_os = "linux")]
mod service;

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("The Monitor service requires Linux");
    std::process::ExitCode::FAILURE
}

#[cfg(target_os = "linux")]
#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    use rustls::{
        ServerConfig,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    };
    use std::sync::Arc;
    use tokio::{
        net::TcpListener,
        signal::unix::{SignalKind, signal},
    };
    use tokio_rustls::TlsAcceptor;
    use zeroize::Zeroizing;

    let config::Serve {
        directory,
        listen,
        retention_days,
        tls,
    } = match config::parse(std::env::args().skip(1))? {
        config::Command::Help => {
            println!(
                "ruserbox-monitor password (--data-dir DIR | --config FILE) --password-env VARIABLE\nruserbox-monitor serve [--config FILE] [--data-dir DIR] [--listen ADDRESS] [--tls-cert PEM --tls-key PEM] [--metrics-days DAYS]"
            );
            return Ok(());
        }
        config::Command::Password {
            directory,
            password_env,
        } => {
            let password = Zeroizing::new(
                std::env::var(password_env)
                    .map_err(|_| anyhow::anyhow!("password environment variable unavailable"))?,
            );
            control::Control::set_password(&directory, &password)?;
            return Ok(());
        }
        config::Command::Serve(settings) => settings,
    };
    let tls = match tls {
        Some(paths) => {
            let chain =
                CertificateDer::pem_file_iter(paths.certificate)?.collect::<Result<Vec<_>, _>>()?;
            let key = PrivateKeyDer::from_pem_file(paths.private_key)?;
            #[allow(deprecated)]
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let config = ServerConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()?
                .with_no_client_auth()
                .with_single_cert(chain, key)?;
            Some(TlsAcceptor::from(Arc::new(config)))
        }
        None => None,
    };
    let control = control::Control::open(&directory)?;
    let history = service::History::open(&directory, retention_days)?;
    let listener = TcpListener::bind(listen).await?;
    eprintln!("Monitor listening on {}", listener.local_addr()?);
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let mut terminate = signal(SignalKind::terminate())?;
    let mut serve = std::pin::pin!(service::run(listener, control, history, tls, shutdown_rx));
    tokio::select! {
        result = &mut serve => return result.map_err(Into::into),
        result = tokio::signal::ctrl_c() => {
            result?;
            let _ = shutdown_tx.send(true);
        }
        _ = terminate.recv() => {
            let _ = shutdown_tx.send(true);
        }
    }
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), serve).await;
    Ok(())
}
