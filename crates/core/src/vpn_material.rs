//! Certificates and keys of a VPN. [`normalise`] is the only way into a [`Bundle`]: it
//! decodes what it is given and writes the text again, so nothing else in an input can
//! reach a client's configuration. Import, save, a stored bundle and the privileged broker
//! all go through it. Errors are fixed texts that never contain input.
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use std::{collections::BTreeMap, fmt};
use zeroize::Zeroizing;

/// `openssl ecparam -genkey` writes this block before the key.
const EC_PARAMETERS: &str = "EC PARAMETERS";
/// Comment lines of `openssl pkcs12`: the only ones that may contain a `<`. They are
/// dropped like every other comment, and refused inside an envelope.
const NO_ATTRIBUTES: [&str; 2] = [
    "Bag Attributes: <No Attributes>",
    "Key Attributes: <No Attributes>",
];
/// Decoded size of everything in one bundle.
pub const MATERIAL_MAX: usize = 128 * 1024;
/// Size of one input: text for [`MATERIAL_MAX`] bytes, with room for comments.
pub const INPUT_MAX: usize = 256 * 1024;
/// Size of a bundle as JSON. Sealing adds 40 bytes, and storage takes 200,000.
pub const BUNDLE_MAX: usize = 199_960;
/// Certificates or lists in one input. Bounds what their envelopes add.
const BLOCKS_MAX: usize = 256;
const STATIC_KEY: &str = "OpenVPN Static key V1";

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "kebab-case")]
pub enum Material {
    Ca,
    Cert,
    Key,
    Pkcs12,
    ExtraCerts,
    Crl,
    TlsAuth,
    TlsCrypt,
    TlsCryptV2,
}
impl Material {
    pub const ALL: [Self; 9] = [
        Self::Ca,
        Self::Cert,
        Self::Key,
        Self::Pkcs12,
        Self::ExtraCerts,
        Self::Crl,
        Self::TlsAuth,
        Self::TlsCrypt,
        Self::TlsCryptV2,
    ];
    /// The name in a profile, in storage and as an inline block.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Ca => "ca",
            Self::Cert => "cert",
            Self::Key => "key",
            Self::Pkcs12 => "pkcs12",
            Self::ExtraCerts => "extra-certs",
            Self::Crl => "crl",
            Self::TlsAuth => "tls-auth",
            Self::TlsCrypt => "tls-crypt",
            Self::TlsCryptV2 => "tls-crypt-v2",
        }
    }
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }
    fn labels(self) -> &'static [&'static str] {
        match self {
            Self::Ca | Self::Cert | Self::ExtraCerts => &["CERTIFICATE"],
            Self::Crl => &["X509 CRL"],
            Self::Key => &[
                "PRIVATE KEY",
                "ENCRYPTED PRIVATE KEY",
                "RSA PRIVATE KEY",
                "EC PRIVATE KEY",
            ],
            Self::TlsAuth | Self::TlsCrypt => &[STATIC_KEY],
            Self::TlsCryptV2 => &["OpenVPN tls-crypt-v2 client key"],
            Self::Pkcs12 => &[],
        }
    }
    /// A certificate file can hold a chain. Everything else holds one item.
    fn blocks(self) -> usize {
        match self {
            Self::Ca | Self::Cert | Self::ExtraCerts | Self::Crl => BLOCKS_MAX,
            _ => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaterialError {
    /// Larger than the limits, alone or together with the rest of the bundle.
    TooLarge,
    /// Nothing of this kind in the input.
    Missing,
    /// Another type of certificate or key than this kind takes.
    WrongType,
    /// Characters that never belong in such a file.
    Forbidden,
    /// Incomplete or damaged.
    Damaged,
    /// The JSON of a bundle has an unknown or repeated kind, or another shape.
    Bundle,
}
impl fmt::Display for MaterialError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::TooLarge => "The certificates and keys are larger than 128 KiB.",
            Self::Missing => "The file does not contain the expected certificate or key.",
            Self::WrongType => "The file contains another type of certificate or key.",
            Self::Forbidden => "The certificate or key contains characters that are not allowed.",
            Self::Damaged => "The certificate or key is incomplete or damaged.",
            Self::Bundle => "The stored certificates and keys cannot be read.",
        })
    }
}
impl std::error::Error for MaterialError {}

/// Whether a key needs a passphrase, as far as its envelope tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyState {
    Plain,
    Encrypted,
    /// PKCS#12: only the client can tell.
    Unknown,
}

/// Decode and build the text again. The result is PEM, or for PKCS#12 the decoded bytes.
/// Applying it to its own result changes nothing.
pub fn normalise(kind: Material, input: &[u8]) -> Result<Zeroizing<Vec<u8>>, MaterialError> {
    rebuild(kind, input).map(|item| item.data)
}

#[derive(Clone)]
struct Item {
    data: Zeroizing<Vec<u8>>,
    decoded: usize,
}

fn rebuild(kind: Material, input: &[u8]) -> Result<Item, MaterialError> {
    if input.len() > INPUT_MAX {
        return Err(MaterialError::TooLarge);
    }
    let item = if kind == Material::Pkcs12 {
        let data = pkcs12(input)?;
        Item {
            decoded: data.len(),
            data,
        }
    } else {
        pem(kind, input)?
    };
    if item.decoded > MATERIAL_MAX {
        return Err(MaterialError::TooLarge);
    }
    Ok(item)
}

/// A binary file starts with a SEQUENCE (0x30), which Base64 of one never does.
fn pkcs12(input: &[u8]) -> Result<Zeroizing<Vec<u8>>, MaterialError> {
    let data = if input.first() == Some(&0x30) {
        Zeroizing::new(input.to_vec())
    } else {
        let mut text = Zeroizing::new(Vec::with_capacity(input.len()));
        for &b in input {
            match b {
                b'\n' | b'\r' | b' ' => {}
                b'<' => return Err(MaterialError::Forbidden),
                b if b.is_ascii_control() => return Err(MaterialError::Forbidden),
                b => text.push(b),
            }
        }
        if text.is_empty() {
            return Err(MaterialError::Missing);
        }
        decode(&text)?
    };
    // Older programs write the outer sequence with an indefinite length (0x80).
    let rest = data.get(2..).ok_or(MaterialError::Damaged)?;
    let complete = match data[1] {
        0x80 => !rest.is_empty(),
        n @ 0..0x80 => rest.len() == usize::from(n),
        n => {
            let digits = usize::from(n & 0x7f);
            digits <= 4
                && rest.len() > digits
                && rest[..digits]
                    .iter()
                    .fold(0_u64, |len, b| len << 8 | u64::from(*b))
                    == (rest.len() - digits) as u64
        }
    };
    if data[0] != 0x30 || !complete {
        return Err(MaterialError::Damaged);
    }
    Ok(data)
}

fn decode(text: &[u8]) -> Result<Zeroizing<Vec<u8>>, MaterialError> {
    // Large enough up front, so that no copy of a key is left behind by growing.
    let mut out = Zeroizing::new(vec![0; text.len() / 4 * 3 + 3]);
    let len = STANDARD
        .decode_slice(text, &mut out)
        .map_err(|_| MaterialError::Damaged)?;
    if len == 0 {
        return Err(MaterialError::Damaged);
    }
    out.truncate(len);
    Ok(out)
}

/// 48 bytes make one line of 64 characters.
fn encode(data: &[u8], out: &mut Vec<u8>) {
    for chunk in data.chunks(48) {
        let mut line = Zeroizing::new([0; 64]);
        let len = STANDARD
            .encode_slice(chunk, &mut line[..])
            .expect("48 bytes fit in 64 characters");
        out.extend_from_slice(&line[..len]);
        out.push(b'\n');
    }
}

fn encoded_len(decoded: usize) -> usize {
    let text = decoded.div_ceil(3) * 4;
    text + text.div_ceil(64)
}

fn pem(kind: Material, input: &[u8]) -> Result<Item, MaterialError> {
    let input = input.strip_prefix(b"\xef\xbb\xbf").unwrap_or(input);
    let text = std::str::from_utf8(input).map_err(|_| MaterialError::Forbidden)?;
    let forbidden = |c: char| c == '<' || (c.is_control() && c != '\n' && c != '\r');
    if text
        .split(['\n', '\r'])
        .any(|line| !NO_ATTRIBUTES.contains(&line.trim_matches(' ')) && line.contains(forbidden))
    {
        return Err(MaterialError::Forbidden);
    }
    let mut out = Zeroizing::new(Vec::with_capacity(input.len() + input.len() / 32 + 128));
    let mut decoded = 0;
    let mut blocks = 0;
    let mut parameters = false;
    let mut lines = text.split(['\n', '\r']).map(|line| line.trim_matches(' '));
    while let Some(line) = lines.next() {
        if !line.starts_with("-----") {
            continue; // Comments around the envelope are dropped.
        }
        let label = line
            .strip_prefix("-----BEGIN ")
            .and_then(|rest| rest.strip_suffix("-----"))
            .ok_or(MaterialError::Damaged)?;
        if kind == Material::Key && label == EC_PARAMETERS && blocks == 0 && !parameters {
            skip_parameters(&mut lines)?;
            parameters = true;
            continue;
        }
        // From here on only this fixed text is used, not the one from the input.
        let label = *kind
            .labels()
            .iter()
            .find(|known| **known == label)
            .ok_or(MaterialError::WrongType)?;
        if parameters && label != "EC PRIVATE KEY" {
            return Err(MaterialError::WrongType);
        }
        blocks += 1;
        if blocks > kind.blocks() {
            return Err(if kind.blocks() == 1 {
                MaterialError::Damaged
            } else {
                MaterialError::TooLarge
            });
        }
        let mut body = Zeroizing::new(Vec::with_capacity(input.len()));
        let mut headers = Vec::new();
        loop {
            let line = lines.next().ok_or(MaterialError::Damaged)?;
            if let Some(end) = line.strip_prefix("-----END ") {
                if end.strip_suffix("-----") != Some(label) {
                    return Err(MaterialError::Damaged);
                }
                break;
            }
            if line.contains(':') {
                // Only the traditional encrypted form has headers, before the data.
                if !body.is_empty() || headers.len() == 2 {
                    return Err(MaterialError::Damaged);
                }
                headers.push(line);
            } else {
                body.extend_from_slice(line.as_bytes());
            }
        }
        out.extend_from_slice(format!("-----BEGIN {label}-----\n").as_bytes());
        match headers[..] {
            [] => {}
            [encrypted, cipher] if ["RSA PRIVATE KEY", "EC PRIVATE KEY"].contains(&label) => {
                let known = encrypted == "Proc-Type: 4,ENCRYPTED"
                    && cipher
                        .strip_prefix("DEK-Info: ")
                        .and_then(|info| info.split_once(','))
                        .is_some_and(|(name, iv)| {
                            (1..=32).contains(&name.len())
                                && name
                                    .bytes()
                                    .all(|b| matches!(b, b'A'..=b'Z' | b'0'..=b'9' | b'-'))
                                && (1..=64).contains(&iv.len())
                                && iv.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F'))
                        });
                if !known {
                    return Err(MaterialError::Damaged);
                }
                out.extend_from_slice(encrypted.as_bytes());
                out.push(b'\n');
                out.extend_from_slice(cipher.as_bytes());
                out.extend_from_slice(b"\n\n");
            }
            _ => return Err(MaterialError::Damaged),
        }
        if label == STATIC_KEY {
            if body.len() != 512 || !body.iter().all(u8::is_ascii_hexdigit) {
                return Err(MaterialError::Damaged);
            }
            body.make_ascii_lowercase();
            for line in body.chunks(32) {
                out.extend_from_slice(line);
                out.push(b'\n');
            }
            decoded += 256;
        } else {
            let data = decode(&body)?;
            decoded += data.len();
            encode(&data, &mut out);
        }
        out.extend_from_slice(format!("-----END {label}-----\n").as_bytes());
    }
    if blocks == 0 {
        return Err(if parameters {
            MaterialError::WrongType
        } else {
            MaterialError::Missing
        });
    }
    Ok(Item { data: out, decoded })
}

/// Read to the end of an [`EC_PARAMETERS`] block. The key names its curve itself, so
/// nothing of the block is kept.
fn skip_parameters<'a>(lines: &mut impl Iterator<Item = &'a str>) -> Result<(), MaterialError> {
    let mut body = Vec::new();
    loop {
        let line = lines.next().ok_or(MaterialError::Damaged)?;
        if let Some(end) = line.strip_prefix("-----END ") {
            if end.strip_suffix("-----") != Some(EC_PARAMETERS) {
                return Err(MaterialError::Damaged);
            }
            return decode(&body).map(|_| ());
        }
        body.extend_from_slice(line.as_bytes());
    }
}

/// The certificates and keys of one profile, all of them normalised. Has no `Debug`.
/// Reading one from JSON normalises everything in it again.
#[derive(Clone, Default)]
pub struct Bundle(BTreeMap<Material, Item>);

impl Bundle {
    pub fn new() -> Self {
        Self::default()
    }
    /// Normalise and add, or replace this kind. On an error the bundle stays as it was.
    pub fn insert(&mut self, kind: Material, input: &[u8]) -> Result<(), MaterialError> {
        let item = rebuild(kind, input)?;
        let others = self.0.iter().filter(|(other, _)| **other != kind);
        let (decoded, size) = others.fold(
            (item.decoded, json_len(kind, &item)),
            |(decoded, size), (kind, item)| (decoded + item.decoded, size + json_len(*kind, item)),
        );
        if decoded > MATERIAL_MAX || size + 2 > BUNDLE_MAX {
            return Err(MaterialError::TooLarge);
        }
        self.0.insert(kind, item);
        Ok(())
    }
    pub fn remove(&mut self, kind: Material) -> bool {
        self.0.remove(&kind).is_some()
    }
    /// What [`normalise`] returned: PEM, or the bytes of a PKCS#12 file.
    pub fn get(&self, kind: Material) -> Option<&[u8]> {
        self.0.get(&kind).map(|item| item.data.as_slice())
    }
    /// The lines for an inline block of an OpenVPN configuration.
    pub fn inline(&self, kind: Material) -> Option<Zeroizing<String>> {
        self.0.get(&kind).map(|item| text(kind, item))
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn contains(&self, kind: Material) -> bool {
        self.0.contains_key(&kind)
    }
    /// Sorted names, as a profile's `needs` and the store expect them.
    pub fn kinds(&self) -> Vec<String> {
        let mut names: Vec<_> = self.0.keys().map(|kind| kind.name().to_owned()).collect();
        names.sort();
        names
    }
    /// `None` without a key.
    pub fn key_state(&self) -> Option<KeyState> {
        if let Some(key) = self.get(Material::Key) {
            let encrypted = key.starts_with(b"-----BEGIN ENCRYPTED PRIVATE KEY-----\n")
                || key
                    .split(|b| *b == b'\n')
                    .nth(1)
                    .is_some_and(|line| line.starts_with(b"Proc-Type:"));
            return Some(if encrypted {
                KeyState::Encrypted
            } else {
                KeyState::Plain
            });
        }
        self.contains(Material::Pkcs12).then_some(KeyState::Unknown)
    }
    /// What gets sealed.
    pub fn to_json(&self) -> Zeroizing<Vec<u8>> {
        let mut out = Zeroizing::new(Vec::with_capacity(BUNDLE_MAX));
        serde_json::to_writer(&mut *out, self).expect("text is always valid JSON");
        out
    }
    /// Open what [`Bundle::to_json`] wrote. Trusts nothing in it.
    pub fn from_json(json: &[u8]) -> Result<Self, MaterialError> {
        if json.len() > BUNDLE_MAX {
            return Err(MaterialError::TooLarge);
        }
        serde_json::from_slice(json).map_err(|_| MaterialError::Bundle)
    }
}

fn text(kind: Material, item: &Item) -> Zeroizing<String> {
    let bytes = if kind == Material::Pkcs12 {
        let mut out = Vec::with_capacity(encoded_len(item.data.len()));
        encode(&item.data, &mut out);
        out
    } else {
        item.data.to_vec()
    };
    Zeroizing::new(String::from_utf8(bytes).expect("normalised text is ASCII"))
}

/// Length of `"kind":"text",`. A line end takes two bytes in JSON, and nothing else is
/// escaped.
fn json_len(kind: Material, item: &Item) -> usize {
    let text = if kind == Material::Pkcs12 {
        encoded_len(item.data.len()) + item.data.len().div_ceil(48)
    } else {
        item.data.len() + item.data.iter().filter(|b| **b == b'\n').count()
    };
    kind.name().len() + text + 6
}

impl Serialize for Bundle {
    fn serialize<S: Serializer>(&self, out: S) -> Result<S::Ok, S::Error> {
        out.collect_map(
            self.0
                .iter()
                .map(|(kind, item)| (kind.name(), Inline(text(*kind, item)))),
        )
    }
}
struct Inline(Zeroizing<String>);
impl Serialize for Inline {
    fn serialize<S: Serializer>(&self, out: S) -> Result<S::Ok, S::Error> {
        out.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Bundle {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Kinds;
        impl<'de> de::Visitor<'de> for Kinds {
            type Value = Bundle;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("certificates and keys by kind")
            }
            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Bundle, A::Error> {
                let mut bundle = Bundle::new();
                while let Some(name) = map.next_key::<String>()? {
                    let kind = Material::from_name(&name)
                        .filter(|kind| !bundle.contains(*kind))
                        .ok_or_else(|| de::Error::custom(MaterialError::Bundle))?;
                    let text = Zeroizing::new(map.next_value::<String>()?);
                    bundle
                        .insert(kind, text.as_bytes())
                        .map_err(de::Error::custom)?;
                }
                Ok(bundle)
            }
        }
        input.deserialize_map(Kinds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(label: &str, body: &str) -> String {
        format!("-----BEGIN {label}-----\n{body}\n-----END {label}-----\n")
    }
    fn wrapped(label: &str, data: &[u8]) -> String {
        let mut body = Vec::new();
        encode(data, &mut body);
        block(label, String::from_utf8(body).unwrap().trim_end())
    }
    fn hex() -> String {
        ["0123456789abcdef0123456789abcdef"; 16].join("\n")
    }
    fn sample(kind: Material) -> Vec<u8> {
        match kind {
            Material::Ca | Material::Cert | Material::ExtraCerts => {
                wrapped("CERTIFICATE", &[7; 700]).into()
            }
            Material::Crl => wrapped("X509 CRL", &[8; 100]).into(),
            Material::Key => wrapped("PRIVATE KEY", &[9; 121]).into(),
            Material::Pkcs12 => [&[0x30, 0x82, 1, 0][..], &[5; 256]].concat(),
            Material::TlsAuth | Material::TlsCrypt => block(STATIC_KEY, &hex()).into(),
            Material::TlsCryptV2 => wrapped("OpenVPN tls-crypt-v2 client key", &[3; 300]).into(),
        }
    }
    fn error(kind: Material, input: impl AsRef<[u8]>) -> MaterialError {
        normalise(kind, input.as_ref()).err().unwrap()
    }

    #[test]
    fn names_match_the_profile_and_json() {
        let mut names: Vec<_> = Material::ALL.iter().map(|kind| kind.name()).collect();
        for kind in Material::ALL {
            assert_eq!(Material::from_name(kind.name()), Some(kind));
            assert_eq!(serde_json::to_value(kind).unwrap(), kind.name());
        }
        names.sort();
        assert_eq!(names, rs_termix_sync::openvpn::MATERIAL_KINDS);
        assert_eq!(Material::from_name("plugin"), None);
    }

    #[test]
    fn valid_input_is_rebuilt_without_its_surroundings() {
        for kind in Material::ALL {
            let clean = sample(kind);
            let once = normalise(kind, &clean).unwrap();
            assert_eq!(*once, clean, "{kind:?}");
            assert_eq!(*normalise(kind, &once).unwrap(), clean);
        }
        let pem = wrapped("CERTIFICATE", &[7; 700]);
        let untidy = format!(
            "\u{feff}subject: CN = J\u{f6}rg\r\n# plugin evil.so\r\n  {}\r\ntrailing",
            pem.replace('\n', "  \r\n")
        );
        assert_eq!(
            *normalise(Material::Ca, untidy.as_bytes()).unwrap(),
            pem.as_bytes()
        );
        // Other line lengths and a chain.
        let one_line = block("CERTIFICATE", &STANDARD.encode([7; 700]));
        let chain = format!("{one_line}note\n{pem}");
        assert_eq!(
            *normalise(Material::Cert, chain.as_bytes()).unwrap(),
            format!("{pem}{pem}").as_bytes()
        );
        let upper = block(STATIC_KEY, &hex().to_uppercase().replace('\n', ""));
        assert_eq!(
            *normalise(Material::TlsAuth, upper.as_bytes()).unwrap(),
            sample(Material::TlsAuth)
        );
        // PKCS#12 as Base64, with and without line ends.
        let binary = sample(Material::Pkcs12);
        let base64 = STANDARD.encode(&binary);
        for text in [
            base64.clone(),
            format!("{}\r\n{}\n", &base64[..64], &base64[64..]),
        ] {
            assert_eq!(
                *normalise(Material::Pkcs12, text.as_bytes()).unwrap(),
                binary
            );
        }
    }

    #[test]
    fn a_closing_tag_or_a_directive_is_never_copied() {
        for kind in Material::ALL {
            let text = if kind == Material::Pkcs12 {
                STANDARD.encode(sample(kind))
            } else {
                String::from_utf8(sample(kind)).unwrap()
            };
            let name = kind.name();
            for smuggled in [
                format!("</{name}>\nplugin evil.so\n<{name}>\n"),
                "</ca>\nplugin evil.so\n<ca>\n".into(),
                "</key>\n".into(),
                "</tls-crypt>".into(),
            ] {
                for at in [0, text.len() / 2, text.len()] {
                    let mut input = text.clone();
                    input.insert_str(at, &smuggled);
                    assert_eq!(error(kind, input), MaterialError::Forbidden);
                }
            }
            // Without a tag the line is dropped outside the envelope and refused inside.
            for (at, dropped) in [(0, true), (text.len() / 2, false), (text.len(), true)] {
                let mut input = text.clone();
                input.insert_str(at, "\nplugin evil.so\n");
                match normalise(kind, input.as_bytes()) {
                    Ok(out) => {
                        assert!(dropped && kind != Material::Pkcs12);
                        assert_eq!(*out, sample(kind));
                    }
                    Err(error) => {
                        assert!(!dropped || kind == Material::Pkcs12);
                        assert_eq!(error, MaterialError::Damaged);
                    }
                }
            }
            for control in ['\0', '\t', '\u{1b}', '\u{7f}', '\u{85}'] {
                assert_ne!(
                    normalise(kind, format!("{text}{control}").as_bytes()).err(),
                    None
                );
            }
        }
        assert_eq!(error(Material::Ca, b"\xff\xfe"), MaterialError::Forbidden);
    }

    #[test]
    fn comments_of_openssl_pkcs12_are_dropped() {
        // The layout of `openssl pkcs12 -nodes -nocerts` and `-nokeys`.
        for kind in [Material::Key, Material::Ca, Material::Cert] {
            let clean = String::from_utf8(sample(kind)).unwrap();
            for comments in [
                "Bag Attributes\n    localKeyID: A9 0D 4C 39 \nKey Attributes: <No Attributes>\n",
                "Bag Attributes: <No Attributes>\r\nKey Attributes: <No Attributes>\r\n",
            ] {
                let out = normalise(kind, format!("{comments}{clean}").as_bytes()).unwrap();
                assert_eq!(*out, clean.as_bytes());
            }
            for line in [
                "Key Attributes: <No Attributes></key>",
                "Key Attributes: <no attributes>",
                "Key Attributes: <ca>",
                "x Key Attributes: <No Attributes>",
                "Key Attributes: <No Attributes>\t",
                "<No Attributes>",
            ] {
                assert_eq!(
                    error(kind, format!("{line}\n{clean}")),
                    MaterialError::Forbidden,
                    "{line}"
                );
            }
            // Inside an envelope they are damage like any other line.
            for line in NO_ATTRIBUTES {
                for count in [1, 2] {
                    let inside = format!("-----\n{}", format!("{line}\n").repeat(count));
                    assert_eq!(
                        error(kind, clean.replacen("-----\n", &inside, 1)),
                        MaterialError::Damaged
                    );
                }
            }
        }
    }

    #[test]
    fn curve_parameters_before_an_ec_key_are_dropped() {
        use MaterialError::{Damaged, Forbidden, WrongType};
        // The layout of `openssl ecparam -name prime256v1 -genkey`.
        let parameters = block(EC_PARAMETERS, "BggqhkjOPQMBBw==");
        let key = wrapped("EC PRIVATE KEY", &[1; 121]);
        let out = normalise(Material::Key, format!("{parameters}{key}").as_bytes()).unwrap();
        assert_eq!(*out, key.as_bytes());
        let other = wrapped("PRIVATE KEY", &[1; 121]);
        for (text, expected) in [
            (parameters.clone(), WrongType),
            (format!("{parameters}{other}"), WrongType),
            (format!("{key}{parameters}"), WrongType),
            (format!("{parameters}{parameters}{key}"), WrongType),
            (format!("{}{key}", block(EC_PARAMETERS, "")), Damaged),
            (
                format!("{}{key}", block(EC_PARAMETERS, "plugin evil.so")),
                Damaged,
            ),
            (
                format!("{}{key}", block(EC_PARAMETERS, "</key>")),
                Forbidden,
            ),
            (format!("-----BEGIN EC PARAMETERS-----\n{key}"), Damaged),
            ("-----BEGIN EC PARAMETERS-----\nAAAA\n".into(), Damaged),
        ] {
            assert_eq!(error(Material::Key, &text), expected, "{text}");
        }
        for kind in [Material::Ca, Material::Cert, Material::Crl] {
            let mut input = parameters.clone().into_bytes();
            input.extend(sample(kind));
            assert_eq!(error(kind, input), WrongType);
        }
    }

    #[test]
    fn other_types_and_damaged_envelopes_are_refused() {
        use MaterialError::{Damaged, Missing, WrongType};
        for (kind, label) in [
            (Material::Ca, "TRUSTED CERTIFICATE"),
            (Material::Cert, "X509 CERTIFICATE"),
            (Material::Cert, "PRIVATE KEY"),
            (Material::Key, "OPENSSH PRIVATE KEY"),
            (Material::Key, "CERTIFICATE"),
            (Material::Crl, "CERTIFICATE"),
            (Material::TlsAuth, "PRIVATE KEY"),
            (Material::TlsCryptV2, "OpenVPN tls-crypt-v2 server key"),
        ] {
            assert_eq!(error(kind, wrapped(label, &[1; 60])), WrongType, "{label}");
            // Also after something valid.
            let mut mixed = sample(kind);
            mixed.extend(wrapped(label, &[1; 60]).into_bytes());
            assert_eq!(error(kind, mixed), WrongType);
        }
        for kind in Material::ALL {
            assert_eq!(error(kind, ""), Missing);
        }
        assert_eq!(error(Material::Ca, "/etc/openvpn/ca.crt"), Missing);
        for (kind, text) in [
            (
                Material::Ca,
                "-----BEGIN CERTIFICATE-----\nAAAA\n".to_owned(),
            ),
            (Material::Ca, "-----END CERTIFICATE-----\n".into()),
            (
                Material::Ca,
                "-----BEGIN CERTIFICATE\nAAAA\n-----END CERTIFICATE-----".into(),
            ),
            (
                Material::Ca,
                "-----BEGIN CERTIFICATE-----\nAAAA\n-----END X509 CRL-----".into(),
            ),
            (Material::Ca, block("CERTIFICATE", "")),
            (Material::Ca, block("CERTIFICATE", "AAA")),
            (Material::Ca, block("CERTIFICATE", "AAB=")),
            (Material::Ca, block("CERTIFICATE", "AA==AAAA")),
            (Material::Ca, block("CERTIFICATE", "AA AA")),
            (
                Material::Ca,
                block(
                    "CERTIFICATE",
                    "Proc-Type: 4,ENCRYPTED\nDEK-Info: A,0\n\nAAAA",
                ),
            ),
            (Material::TlsAuth, block(STATIC_KEY, &hex()[1..])),
            (
                Material::TlsAuth,
                block(STATIC_KEY, &format!("{}00", hex())),
            ),
            (
                Material::TlsAuth,
                block(STATIC_KEY, &hex().replace('f', "g")),
            ),
            (Material::TlsAuth, block(STATIC_KEY, &hex()).repeat(2)),
            (Material::Key, wrapped("PRIVATE KEY", &[1; 60]).repeat(2)),
        ] {
            assert_eq!(error(kind, &text), Damaged, "{text}");
        }
        for der in [
            &[0x30][..],
            &[0x30, 0x80],
            &[0x30, 5, 1, 2],
            &[0x30, 2, 1, 2, 3],
            &[0x30, 0x85, 0, 0, 0, 0, 1, 1],
            &[0x30, 0x82, 1],
        ] {
            assert_eq!(error(Material::Pkcs12, der), Damaged);
        }
        assert_eq!(error(Material::Pkcs12, STANDARD.encode([4, 1, 1])), Damaged);
        normalise(Material::Pkcs12, &[0x30, 0x80, 1, 0, 0]).unwrap();
    }

    #[test]
    fn keys_tell_whether_they_need_a_passphrase() {
        let mut bundle = Bundle::new();
        assert_eq!(bundle.key_state(), None);
        bundle
            .insert(Material::Pkcs12, &sample(Material::Pkcs12))
            .unwrap();
        assert_eq!(bundle.key_state(), Some(KeyState::Unknown));
        assert!(bundle.remove(Material::Pkcs12) && !bundle.remove(Material::Pkcs12));

        let legacy = |headers: &str| block("RSA PRIVATE KEY", &format!("{headers}\n\nAAAA"));
        let good = "Proc-Type: 4,ENCRYPTED\nDEK-Info: AES-256-CBC,00FF";
        for (text, state) in [
            (wrapped("PRIVATE KEY", &[1; 60]), KeyState::Plain),
            (wrapped("RSA PRIVATE KEY", &[1; 60]), KeyState::Plain),
            (wrapped("EC PRIVATE KEY", &[1; 60]), KeyState::Plain),
            (
                wrapped("ENCRYPTED PRIVATE KEY", &[1; 60]),
                KeyState::Encrypted,
            ),
            (legacy(good), KeyState::Encrypted),
        ] {
            bundle.insert(Material::Key, text.as_bytes()).unwrap();
            assert_eq!(bundle.key_state(), Some(state));
            assert_eq!(bundle.get(Material::Key).unwrap(), text.as_bytes());
        }
        for headers in [
            "Proc-Type: 4,ENCRYPTED",
            "DEK-Info: AES-256-CBC,00FF",
            "DEK-Info: AES-256-CBC,00FF\nProc-Type: 4,ENCRYPTED",
            "Proc-Type: 4,MIC-ONLY\nDEK-Info: AES-256-CBC,00FF",
            "Proc-Type: 4,ENCRYPTED\nDEK-Info: aes,00FF",
            "Proc-Type: 4,ENCRYPTED\nDEK-Info: AES-256-CBC,00ff",
            "Proc-Type: 4,ENCRYPTED\nDEK-Info: AES-256-CBC,",
            "Proc-Type: 4,ENCRYPTED\nDEK-Info: AES-256-CBC,00FF\nComment: x",
        ] {
            assert_eq!(
                error(Material::Key, legacy(headers)),
                MaterialError::Damaged
            );
        }
        let modern = block("ENCRYPTED PRIVATE KEY", &format!("{good}\n\nAAAA"));
        assert_eq!(error(Material::Key, modern), MaterialError::Damaged);
    }

    #[test]
    fn a_full_bundle_fits_everywhere_and_one_byte_more_does_not() {
        let mut bundle = Bundle::new();
        for kind in [Material::Cert, Material::Key, Material::TlsCrypt] {
            bundle.insert(kind, &sample(kind)).unwrap();
        }
        let rest = MATERIAL_MAX - 700 - 121 - 256;
        // In as many certificates as one file may hold, which costs the most.
        let ca = |size: usize| {
            let mut text = wrapped("CERTIFICATE", &[1; 7]).repeat(BLOCKS_MAX - 1);
            text += &wrapped("CERTIFICATE", &vec![1; size - 7 * (BLOCKS_MAX - 1)]);
            text
        };
        let before = bundle.to_json();
        assert_eq!(
            bundle.insert(Material::Ca, ca(rest + 1).as_bytes()),
            Err(MaterialError::TooLarge)
        );
        assert_eq!(*bundle.to_json(), *before);
        bundle.insert(Material::Ca, ca(rest).as_bytes()).unwrap();
        assert_eq!(bundle.kinds(), ["ca", "cert", "key", "tls-crypt"]);
        let json = bundle.to_json();
        assert!(json.len() <= BUNDLE_MAX);
        let read = Bundle::from_json(&json).unwrap();
        assert_eq!(*read.to_json(), *json);
        // Replacing a kind does not count it twice.
        bundle.insert(Material::Ca, ca(rest).as_bytes()).unwrap();

        let binary = |size: usize| {
            let len = u32::try_from(size - 6).unwrap().to_be_bytes();
            [&[0x30, 0x84][..], &len, &vec![1; size - 6]].concat()
        };
        let mut alone = Bundle::new();
        assert_eq!(
            alone.insert(Material::Pkcs12, &binary(MATERIAL_MAX + 1)),
            Err(MaterialError::TooLarge)
        );
        alone
            .insert(Material::Pkcs12, &binary(MATERIAL_MAX))
            .unwrap();
        let json = alone.to_json();
        assert!(json.len() <= BUNDLE_MAX);
        assert_eq!(
            Bundle::from_json(&json)
                .unwrap()
                .get(Material::Pkcs12)
                .unwrap(),
            binary(MATERIAL_MAX)
        );
        assert_eq!(
            error(Material::Ca, vec![b'#'; INPUT_MAX + 1]),
            MaterialError::TooLarge
        );
        let many = wrapped("CERTIFICATE", &[1; 7]).repeat(BLOCKS_MAX + 1);
        assert_eq!(error(Material::Ca, many), MaterialError::TooLarge);
    }

    #[test]
    fn computed_and_written_sizes_agree() {
        for kind in Material::ALL {
            for size in [1, 2, 3, 47, 48, 49, 95, 96, 97, 200] {
                let input = match kind.labels() {
                    [] => [&[0x30, 0x81, size as u8][..], &vec![1; size]].concat(),
                    [STATIC_KEY] => sample(kind),
                    labels => wrapped(labels[0], &vec![1; size]).into_bytes(),
                };
                let mut bundle = Bundle::new();
                bundle.insert(kind, &input).unwrap();
                let expected = json_len(kind, &bundle.0[&kind]) + 1;
                assert_eq!(bundle.to_json().len(), expected);
            }
        }
    }

    #[test]
    fn a_bundle_from_json_is_normalised_again() {
        let mut bundle = Bundle::new();
        for kind in Material::ALL {
            bundle.insert(kind, &sample(kind)).unwrap();
            let inline = bundle.inline(kind).unwrap();
            assert!(inline.is_ascii() && !inline.contains('<') && inline.ends_with('\n'));
        }
        let json = String::from_utf8(bundle.to_json().to_vec()).unwrap();
        let read = Bundle::from_json(json.as_bytes()).unwrap();
        for kind in Material::ALL {
            assert_eq!(read.get(kind), bundle.get(kind));
        }
        let ca = serde_json::to_string(&*bundle.inline(Material::Ca).unwrap()).unwrap();
        for bad in [
            json.replacen("-----END", "</ca>\\nplugin SECRET\\n-----END", 1),
            json.replacen("\"ca\"", "\"SECRET\"", 1),
            format!("{{\"ca\":{ca},\"ca\":{ca}}}"),
            "{\"ca\":\"SECRET\"}".into(),
            "{\"ca\":[\"SECRET\"]}".into(),
            "[]".into(),
            format!("{json} SECRET"),
        ] {
            let error = Bundle::from_json(bad.as_bytes()).err().unwrap();
            assert!(!format!("{error} {error:?}").contains("SECRET"));
            // Inside another message the parser's own error is all there is.
            let error = serde_json::from_str::<Bundle>(&bad).err().unwrap();
            assert!(bad.starts_with("{\"ca\":[") || !error.to_string().contains("SECRET"));
        }
        assert_eq!(
            Bundle::from_json(&vec![b' '; BUNDLE_MAX + 1]).err(),
            Some(MaterialError::TooLarge)
        );
    }

    #[test]
    fn random_changes_never_panic_or_leave_foreign_lines() {
        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = move |limit: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % limit as u64) as usize
        };
        let pieces: [&[u8]; 8] = [
            b"\n",
            b"-----",
            b"-----BEGIN CERTIFICATE-----\n",
            b"-----END CERTIFICATE-----\n",
            b"plugin x\n",
            b"</ca>",
            b"=",
            b"Proc-Type: 4,ENCRYPTED\n",
        ];
        let mut accepted = 0;
        for round in 0..6000 {
            let kind = Material::ALL[round % Material::ALL.len()];
            let mut input = sample(kind);
            for _ in 0..=next(3) {
                let at = next(input.len());
                match next(3) {
                    0 => input[at] = next(256) as u8,
                    1 => {
                        input.remove(at);
                    }
                    _ => {
                        let piece = pieces[next(pieces.len())].iter().copied();
                        input.splice(at..at, piece);
                    }
                }
            }
            let Ok(out) = normalise(kind, &input) else {
                continue;
            };
            accepted += 1;
            assert_eq!(*normalise(kind, &out).unwrap(), *out);
            if kind == Material::Pkcs12 {
                continue;
            }
            for line in std::str::from_utf8(&out).unwrap().lines() {
                let envelope = kind.labels().iter().any(|label| {
                    line == format!("-----BEGIN {label}-----")
                        || line == format!("-----END {label}-----")
                });
                let data = line.len() <= 64
                    && line
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b));
                assert!(envelope || data, "{line}");
            }
        }
        assert!(accepted > 100);
    }
}
