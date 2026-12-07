use std::collections::HashMap;
use std::io::{BufRead as _, BufReader, Write as _};
use std::net::TcpListener;

use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

const LINUX: &str = "x86_64-unknown-linux-gnu";
const WINDOWS: &str = "x86_64-pc-windows-msvc";

fn keypair() -> (String, minisign::KeyPair) {
    let pair = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
    let public = pair.pk.to_box().unwrap().into_string();
    (public, pair)
}

fn sign(pair: &minisign::KeyPair, data: &[u8], comment: &str) -> String {
    minisign::sign(Some(&pair.pk), &pair.sk, data, Some(comment), None)
        .unwrap()
        .into_string()
}

fn tar_gz(name: &str, content: &[u8]) -> Vec<u8> {
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut builder = tar::Builder::new(encoder);
    let mut header = tar::Header::new_gnu();
    header.set_size(content.len() as u64);
    header.set_mode(0o755);
    header.set_cksum();
    builder.append_data(&mut header, name, content).unwrap();
    builder.into_inner().unwrap().finish().unwrap()
}

fn zip_file(name: &str, content: &[u8]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    writer.start_file(name, options).unwrap();
    writer.write_all(content).unwrap();
    writer.finish().unwrap().into_inner()
}

/// Servidor HTTP mínimo que responde rutas fijas y luego se detiene.
fn serve(routes: HashMap<String, Vec<u8>>, requests: usize) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().take(requests) {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let path = line.split_whitespace().nth(1).unwrap_or("/").to_owned();
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header.trim().is_empty() {
                    break;
                }
            }
            let (status, body) = match routes.get(&path) {
                Some(body) => ("200 OK", body.clone()),
                None => ("404 Not Found", Vec::new()),
            };
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(head.as_bytes()).unwrap();
            stream.write_all(&body).unwrap();
        }
    });
    base
}

fn release_json(base: &str, version: &str, names: &[String]) -> Vec<u8> {
    let assets: Vec<_> = names
        .iter()
        .map(|name| json!({"name": name, "browser_download_url": format!("{base}/dl/{name}")}))
        .collect();
    json!({"tag_name": format!("v{version}"), "draft": false, "prerelease": false,
           "body": "Notas", "assets": assets})
    .to_string()
    .into_bytes()
}

#[test]
fn asset_names_follow_the_target() {
    let v = Version::new(1, 0, 1);
    assert_eq!(
        asset_name(&v, LINUX),
        "freekraken-1.0.1-x86_64-unknown-linux-gnu.tar.gz"
    );
    assert_eq!(
        asset_name(&v, WINDOWS),
        "freekraken-1.0.1-x86_64-pc-windows-msvc.zip"
    );
}

#[test]
fn only_newer_stable_releases_count() {
    let current = Version::new(1, 0, 0);
    let name = asset_name(&Version::new(1, 0, 1), LINUX);
    let names = [name.clone(), format!("{name}.minisig")];
    let newer: Value = serde_json::from_slice(&release_json("http://x", "1.0.1", &names)).unwrap();
    let release = parse_release(&newer, &current, LINUX).unwrap().unwrap();
    assert_eq!(release.version, Version::new(1, 0, 1));
    assert_eq!(release.package.url, format!("http://x/dl/{name}"));

    let same: Value = serde_json::from_slice(&release_json("http://x", "1.0.0", &[])).unwrap();
    assert!(parse_release(&same, &current, LINUX).unwrap().is_none());
    let mut pre = newer.clone();
    pre["prerelease"] = json!(true);
    assert!(parse_release(&pre, &current, LINUX).unwrap().is_none());
    let missing: Value = serde_json::from_slice(&release_json("http://x", "1.0.1", &[])).unwrap();
    assert!(matches!(
        parse_release(&missing, &current, LINUX),
        Err(UpdateError::MissingAsset(_))
    ));
}

#[test]
fn signatures_must_match_key_data_and_comment() {
    let (public, pair) = keypair();
    let key = PublicKey::decode(&public).unwrap();
    let v = Version::new(1, 0, 1);
    let name = asset_name(&v, LINUX);
    let data = b"paquete";
    let good = sign(&pair, data, &format!("file:{name} version:1.0.1"));
    verify(&key, data, &good, &name, &v).unwrap();

    assert!(matches!(
        verify(&key, b"otro", &good, &name, &v),
        Err(UpdateError::BadSignature(_))
    ));
    let other_file = sign(&pair, data, "file:otro.tar.gz version:1.0.1");
    assert!(matches!(
        verify(&key, data, &other_file, &name, &v),
        Err(UpdateError::SignatureMismatch(_))
    ));
    let old_version = sign(&pair, data, &format!("file:{name} version:1.0.0"));
    assert!(matches!(
        verify(&key, data, &old_version, &name, &v),
        Err(UpdateError::SignatureMismatch(_))
    ));
    let (_, stranger) = keypair();
    let foreign = sign(&stranger, data, &format!("file:{name} version:1.0.1"));
    assert!(matches!(
        verify(&key, data, &foreign, &name, &v),
        Err(UpdateError::BadSignature(_))
    ));
}

/// Actualización de punta a punta: 1.0.0 encuentra 1.0.1, la descarga,
/// verifica la firma y reemplaza el ejecutable.
#[test]
fn updates_from_one_release_to_the_next() {
    let (public, pair) = keypair();
    let v = Version::new(1, 0, 1);
    let name = asset_name(&v, LINUX);
    let package = tar_gz("freekraken", b"binario 1.0.1");
    let signature = sign(&pair, &package, &format!("file:{name} version:1.0.1"));
    let mut routes = HashMap::new();
    routes.insert(format!("/dl/{name}"), package);
    routes.insert(format!("/dl/{name}.minisig"), signature.into_bytes());
    // El JSON necesita la URL del servidor: se arranca uno para los
    // paquetes y otro para la API.
    let downloads = serve(routes, 2);
    let mut api = HashMap::new();
    api.insert(
        "/repos/FittyAr/FreeKraken/releases/latest".to_owned(),
        release_json(
            &downloads,
            "1.0.1",
            &[name.clone(), format!("{name}.minisig")],
        ),
    );
    let api_base = serve(api, 1);

    let updater = Updater::new(DEFAULT_REPO, &public, "1.0.0")
        .unwrap()
        .with_api_base(&api_base)
        .with_target(LINUX);
    let release = updater.check().unwrap().unwrap();
    assert_eq!(release.tag, "v1.0.1");

    let dir = tempfile::tempdir().unwrap();
    let path = updater
        .download(&release, &dir.path().join("cache"))
        .unwrap();
    let exe = dir.path().join("freekraken");
    std::fs::write(&exe, b"binario 1.0.0").unwrap();
    updater.install(&path, &exe).unwrap();
    assert_eq!(std::fs::read(&exe).unwrap(), b"binario 1.0.1");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&exe).unwrap().permissions().mode();
        assert_eq!(mode & 0o111, 0o111);
    }
}

#[test]
fn tampered_downloads_are_rejected() {
    let (public, pair) = keypair();
    let v = Version::new(2, 0, 0);
    let name = asset_name(&v, LINUX);
    let package = tar_gz("freekraken", b"bueno");
    let signature = sign(&pair, &package, &format!("file:{name} version:2.0.0"));
    let mut routes = HashMap::new();
    routes.insert(format!("/dl/{name}"), tar_gz("freekraken", b"malo"));
    routes.insert(format!("/dl/{name}.minisig"), signature.into_bytes());
    let base = serve(routes, 2);
    let updater = Updater::new(DEFAULT_REPO, &public, "1.0.0")
        .unwrap()
        .with_target(LINUX);
    let release = Release {
        version: v,
        tag: "v2.0.0".into(),
        notes: String::new(),
        package: Asset {
            name: name.clone(),
            url: format!("{base}/dl/{name}"),
        },
        signature: Asset {
            name: format!("{name}.minisig"),
            url: format!("{base}/dl/{name}.minisig"),
        },
    };
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(
        updater.download(&release, dir.path()),
        Err(UpdateError::BadSignature(_))
    ));
    assert!(!dir.path().join(&name).exists());
}

#[test]
fn windows_packages_are_zip_files() {
    let (public, _) = keypair();
    let updater = Updater::new(DEFAULT_REPO, &public, "1.0.0")
        .unwrap()
        .with_target(WINDOWS);
    let dir = tempfile::tempdir().unwrap();
    let package = dir.path().join("p.zip");
    std::fs::write(&package, zip_file("freekraken.exe", b"exe nuevo")).unwrap();
    let exe = dir.path().join("freekraken.exe");
    std::fs::write(&exe, b"exe viejo").unwrap();
    updater.install(&package, &exe).unwrap();
    assert_eq!(std::fs::read(&exe).unwrap(), b"exe nuevo");

    let empty = dir.path().join("vacio.zip");
    std::fs::write(&empty, zip_file("LEEME.txt", b"")).unwrap();
    assert!(matches!(
        updater.install(&empty, &exe),
        Err(UpdateError::MissingExecutable)
    ));
}

#[test]
fn invalid_keys_are_reported() {
    assert!(matches!(
        Updater::new(DEFAULT_REPO, "no es una clave", "1.0.0"),
        Err(UpdateError::BadPublicKey(_))
    ));
}

/// Los scripts de instalación llevan la misma clave pública que la app.
#[test]
fn install_scripts_embed_the_release_key() {
    let file = include_str!("../../../packaging/minisign.pub");
    let key = file.lines().nth(1).unwrap().trim();
    let sh = include_str!("../../../scripts/install.sh");
    let ps1 = include_str!("../../../scripts/install.ps1");
    assert!(sh.contains(&format!("PUBKEY_DEFAULT=\"{key}\"")));
    assert!(ps1.contains(&format!("$PubKeyDefault = '{key}'")));
    // La clave incluida en la app es válida.
    assert!(matches!(
        Updater::new(DEFAULT_REPO, file, "1.0.0"),
        Ok(_) | Err(UpdateError::UnsupportedTarget)
    ));
}

/// `.tar.gz` con varias entradas (ruta, contenido, modo).
fn tar_gz_entries(entries: &[(&str, &[u8], u32)]) -> Vec<u8> {
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut builder = tar::Builder::new(encoder);
    for (name, content, mode) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(*mode);
        header.set_cksum();
        builder.append_data(&mut header, name, *content).unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap()
}

/// Paquete de macOS como lo genera el flujo de release.
fn mac_package(version: &str) -> Vec<u8> {
    let plist = format!("<plist>{version}</plist>");
    let binary = format!("binario {version}");
    let seal = format!("sello {version}");
    tar_gz_entries(&[
        (
            "FreeKraken.app/Contents/Info.plist",
            plist.as_bytes(),
            0o644,
        ),
        (
            "FreeKraken.app/Contents/MacOS/freekraken",
            binary.as_bytes(),
            0o755,
        ),
        (
            "FreeKraken.app/Contents/Resources/freekraken.icns",
            b"icono",
            0o644,
        ),
        (
            "FreeKraken.app/Contents/_CodeSignature/CodeResources",
            seal.as_bytes(),
            0o644,
        ),
    ])
}

/// Crea un `.app` instalado de la versión `version` en `dir`.
fn installed_app(dir: &Path, version: &str) -> PathBuf {
    let app = dir.join("FreeKraken.app");
    let contents = app.join("Contents");
    std::fs::create_dir_all(contents.join("MacOS")).unwrap();
    std::fs::create_dir_all(contents.join("_CodeSignature")).unwrap();
    std::fs::write(
        contents.join("Info.plist"),
        format!("<plist>{version}</plist>"),
    )
    .unwrap();
    std::fs::write(
        contents.join("MacOS/freekraken"),
        format!("binario {version}"),
    )
    .unwrap();
    std::fs::write(
        contents.join("_CodeSignature/CodeResources"),
        format!("sello {version}"),
    )
    .unwrap();
    // Un archivo que la versión nueva ya no trae.
    std::fs::write(contents.join("Resources-viejo.txt"), "sobra").unwrap();
    app
}

#[test]
fn bundles_are_recognized_by_their_path() {
    let exe = Path::new("/Applications/FreeKraken.app/Contents/MacOS/freekraken");
    assert_eq!(
        app_bundle_of(exe),
        Some(PathBuf::from("/Applications/FreeKraken.app"))
    );
    assert_eq!(app_bundle_of(Path::new("/usr/bin/freekraken")), None);
    assert_eq!(
        app_bundle_of(Path::new("/x/FreeKraken/Contents/MacOS/freekraken")),
        None
    );
    assert_eq!(
        app_bundle_of(Path::new("/x/FreeKraken.app/Contents/bin/freekraken")),
        None
    );
}

/// En macOS se reemplaza el `.app` entero: el `Info.plist` y el sello de la
/// firma pasan a ser los de la versión nueva junto con el ejecutable, y no
/// quedan archivos viejos ni carpetas temporales.
#[test]
fn macos_updates_replace_the_whole_app_bundle() {
    let (public, _) = keypair();
    let updater = Updater::new(DEFAULT_REPO, &public, "1.0.0")
        .unwrap()
        .with_target("aarch64-apple-darwin");
    let dir = tempfile::tempdir().unwrap();
    let apps = dir.path().join("Applications");
    let app = installed_app(&apps, "1.0.0");
    let package = dir
        .path()
        .join("freekraken-1.0.1-aarch64-apple-darwin.tar.gz");
    std::fs::write(&package, mac_package("1.0.1")).unwrap();

    let exe = app.join("Contents/MacOS/freekraken");
    updater.install(&package, &exe).unwrap();

    let contents = app.join("Contents");
    assert_eq!(std::fs::read(&exe).unwrap(), b"binario 1.0.1");
    assert_eq!(
        std::fs::read_to_string(contents.join("Info.plist")).unwrap(),
        "<plist>1.0.1</plist>"
    );
    assert_eq!(
        std::fs::read_to_string(contents.join("_CodeSignature/CodeResources")).unwrap(),
        "sello 1.0.1"
    );
    assert!(contents.join("Resources/freekraken.icns").exists());
    assert!(!contents.join("Resources-viejo.txt").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&exe).unwrap().permissions().mode();
        assert_eq!(mode & 0o111, 0o111);
    }
    let left: Vec<_> = std::fs::read_dir(&apps)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left, vec!["FreeKraken.app".to_owned()]);
}

/// Un paquete con rutas que salen de la carpeta se rechaza y la app
/// instalada queda intacta.
#[test]
fn bundles_with_escaping_paths_leave_the_app_untouched() {
    let (public, _) = keypair();
    let updater = Updater::new(DEFAULT_REPO, &public, "1.0.0")
        .unwrap()
        .with_target("aarch64-apple-darwin");
    let dir = tempfile::tempdir().unwrap();
    let app = installed_app(dir.path(), "1.0.0");
    let exe = app.join("Contents/MacOS/freekraken");
    let package = dir.path().join("p.tar.gz");
    // `tar::Builder` no deja escribir `..`: se escribe la ruta a mano en la
    // cabecera.
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut builder = tar::Builder::new(encoder);
    let mut header = tar::Header::new_gnu();
    header.set_size(4);
    header.set_mode(0o644);
    header.as_gnu_mut().unwrap().name[..12].copy_from_slice(b"../fuera.txt");
    header.set_cksum();
    builder.append(&header, &b"malo"[..]).unwrap();
    let bytes = builder.into_inner().unwrap().finish().unwrap();
    std::fs::write(&package, bytes).unwrap();

    assert!(matches!(
        updater.install(&package, &exe),
        Err(UpdateError::UnsafePath(_))
    ));
    assert!(!dir.path().join("fuera.txt").exists());
    assert_eq!(std::fs::read(&exe).unwrap(), b"binario 1.0.0");
    let entries = std::fs::read_dir(dir.path()).unwrap().count();
    // Solo el `.app` y el paquete: la carpeta temporal se borró.
    assert_eq!(entries, 2);
}

/// Un paquete antiguo sin `.app` (solo el ejecutable) sigue sirviendo:
/// se reemplaza el ejecutable dentro del paquete instalado.
#[test]
fn bundles_fall_back_to_the_executable_when_the_package_has_no_app() {
    let (public, _) = keypair();
    let updater = Updater::new(DEFAULT_REPO, &public, "1.0.0")
        .unwrap()
        .with_target("aarch64-apple-darwin");
    let dir = tempfile::tempdir().unwrap();
    let app = installed_app(dir.path(), "1.0.0");
    let exe = app.join("Contents/MacOS/freekraken");
    let package = dir.path().join("p.tar.gz");
    std::fs::write(&package, tar_gz("freekraken", b"binario suelto")).unwrap();
    updater.install(&package, &exe).unwrap();
    assert_eq!(std::fs::read(&exe).unwrap(), b"binario suelto");
    assert!(app.join("Contents/Info.plist").exists());
}

#[test]
fn release_key_is_valid() {
    assert!(parse_public_key(RELEASE_PUBLIC_KEY).is_ok());
}

#[test]
fn verify_signed_returns_the_trusted_comment() {
    let (public, pair) = keypair();
    let key = parse_public_key(&public).unwrap();
    let signature = sign(&pair, b"datos", "file:index.toml serial:3");
    assert_eq!(
        verify_signed(&key, b"datos", &signature).unwrap(),
        "file:index.toml serial:3"
    );
    assert!(matches!(
        verify_signed(&key, b"otros datos", &signature),
        Err(UpdateError::BadSignature(_))
    ));
}
