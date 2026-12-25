//! Level 1 in the browser's place for the capture of a page's assets
//! (`capture-assets-bin.js --client`): reads one address per line, fetches
//! the page with its assets as Firefox 156, and answers with the address.
//!
//!   `level_one_assets <proxy url> <authority.pem>`

use std::error::Error;
use std::io::{BufRead, Write};

use kage_core::domain::{ClaimedOs, ProxyEndpoint, ProxyScheme};
use kage_core::ids::{PersonaId, ProxyId};
use kage_core::secret::Secret;
use kage_core::ssrf::SsrfPolicy;
use kage_http::{ClientFactory, ClientSpec, FetchSpec, HttpSettings, ProfileChoice};
use url::Url;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut arguments = std::env::args().skip(1);
    let proxy = Url::parse(&arguments.next().ok_or("no proxy")?)?;
    let authority = std::fs::read(arguments.next().ok_or("no authority")?)?;

    let mut settings = HttpSettings {
        fetch_subresources: true,
        ..HttpSettings::default()
    };
    // Every asset of the page with every kind, not its first dozen.
    settings.subresources.max = 1_000;
    let factory = ClientFactory::in_memory(settings).with_trust_anchor(authority);
    let spec = ClientSpec::new(ProfileChoice::named("firefox_156", ClaimedOs::Windows)?)
        .for_persona(PersonaId::new());
    let endpoint = ProxyEndpoint {
        id: ProxyId::new(),
        host: proxy.host_str().ok_or("no proxy host")?.to_owned(),
        port: proxy.port().ok_or("no proxy port")?,
        username: Secret::new(proxy.username()),
        password: Secret::new(proxy.password().unwrap_or_default()),
        scheme: ProxyScheme::Http,
    };
    let client = factory.client(&spec, &endpoint).await?;

    for line in std::io::stdin().lock().lines() {
        let line = line?;
        // A page that fails is said, and the next one is still visited.
        match client
            .fetch(&FetchSpec::get(Url::parse(&line)?, SsrfPolicy::default()))
            .await
        {
            Ok(fetched) => {
                let assets = fetched
                    .subresources
                    .map_or_else(Vec::new, |seen| seen.assets);
                for asset in &assets {
                    if let Some(error) = &asset.error {
                        eprintln!("{}: {error}", asset.url);
                    }
                }
                eprintln!("{line}: {}, {} assets", fetched.status, assets.len());
            }
            Err(error) => eprintln!("{line}: {error}"),
        }
        println!("{line}");
        std::io::stdout().flush()?;
    }
    Ok(())
}
