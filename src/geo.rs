//! Shared V2Ray GeoSiteList and GeoIPList data for routing and DNS.
//!
//! Validate one bounded file per list. Compile only categories used by
//! the configuration, once per revision. Request paths hold the resulting Arc
//! directly and do no file I/O, decoding, or locking.

use ipnet::IpNet;
use prost::Message;
use regex::{RegexSet, RegexSetBuilder};
use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
    sync::{Arc, OnceLock},
};

pub const MAX_DATA_BYTES: usize = 32 * 1024 * 1024;
const MAX_CATEGORIES: usize = 16_384;
const MAX_ENTRIES: usize = 2_000_000;
const MAX_RECORD: usize = 4096;
const MAX_PATTERNS: usize = 8192;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum GeoError {
    #[error("geo_invalid_data")]
    Invalid,
    #[error("geo_capacity_exceeded")]
    Capacity,
    #[error("geo_category_missing")]
    Missing,
    #[error("geo_invalid_regex")]
    Regex,
}

#[derive(Default)]
pub struct GeoData {
    sites: HashMap<String, Category<GeoSite>>,
    ips: HashMap<String, Category<GeoIp>>,
}

struct Category<T> {
    bytes: Box<[u8]>,
    compiled: OnceLock<Result<Arc<T>, GeoError>>,
}

impl GeoData {
    /// None denotes an absent file. A supplied empty or malformed file is an error.
    pub fn from_bytes(geosite: Option<&[u8]>, geoip: Option<&[u8]>) -> Result<Self, GeoError> {
        let mut patterns = 0;
        let sites = index(geosite, false, |row| {
            // Count regex and literal-substring patterns across the whole file,
            // including duplicate entries and categories not yet selected.
            let domain = Domain::decode(row).map_err(|_| GeoError::Invalid)?;
            if domain.value.is_empty() || domain.kind > 3 {
                return Err(GeoError::Invalid);
            }
            if domain.kind <= 1 {
                patterns += 1;
                if patterns > MAX_PATTERNS {
                    return Err(GeoError::Capacity);
                }
            }
            Ok(())
        })?;
        let ips = index(geoip, true, |row| network(row).map(|_| ()))?;
        Ok(Self { sites, ips })
    }

    pub fn geosite(&self, code: &str) -> Result<Arc<GeoSite>, GeoError> {
        load(&self.sites, code, GeoSite::compile)
    }

    pub fn geoip(&self, code: &str) -> Result<Arc<GeoIp>, GeoError> {
        load(&self.ips, code, GeoIp::compile)
    }
}

fn code_key(code: &str) -> Result<String, GeoError> {
    if code.is_empty() || code.len() > 128 || !code.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(GeoError::Invalid);
    }
    Ok(code.to_ascii_lowercase())
}

fn load<T>(
    index: &HashMap<String, Category<T>>,
    code: &str,
    compile: fn(&[u8]) -> Result<T, GeoError>,
) -> Result<Arc<T>, GeoError> {
    let category = index.get(&code_key(code)?).ok_or(GeoError::Missing)?;
    category
        .compiled
        .get_or_init(|| compile(&category.bytes).map(Arc::new))
        .clone()
}

// Walk the repeated protobuf fields before allocating any collection of
// records. A short length-delimited field can otherwise inflate into a large
// Vec of empty messages. Both list types use entry=1, country_code=1 and
// repeated domain/cidr=2. Only GeoIP has reverse_match=3.
fn bytes_field<'a>(input: &mut &'a [u8]) -> Result<&'a [u8], GeoError> {
    let len = prost::decode_length_delimiter(&mut *input).map_err(|_| GeoError::Invalid)?;
    let (field, rest) = input.split_at_checked(len).ok_or(GeoError::Invalid)?;
    *input = rest;
    Ok(field)
}

fn category(
    mut input: &[u8],
    geoip: bool,
    mut visit: impl FnMut(&[u8]) -> Result<(), GeoError>,
) -> Result<(&str, bool), GeoError> {
    let mut code = None;
    let mut reverse = None;
    let mut populated = false;
    while let Some((&key, rest)) = input.split_first() {
        input = rest;
        match key {
            0x0a if code.is_none() => {
                code = Some(
                    std::str::from_utf8(bytes_field(&mut input)?).map_err(|_| GeoError::Invalid)?,
                );
            }
            0x12 => {
                let row = bytes_field(&mut input)?;
                if row.len() > MAX_RECORD {
                    return Err(GeoError::Capacity);
                }
                visit(row)?;
                populated = true;
            }
            0x18 if geoip && reverse.is_none() => {
                let (&flag, rest) = input.split_first().ok_or(GeoError::Invalid)?;
                if flag > 1 {
                    return Err(GeoError::Invalid);
                }
                reverse = Some(flag == 1);
                input = rest;
            }
            _ => return Err(GeoError::Invalid),
        }
    }
    if !populated {
        return Err(GeoError::Invalid);
    }
    Ok((code.ok_or(GeoError::Invalid)?, reverse.unwrap_or(false)))
}

fn index<T>(
    data: Option<&[u8]>,
    geoip: bool,
    mut validate: impl FnMut(&[u8]) -> Result<(), GeoError>,
) -> Result<HashMap<String, Category<T>>, GeoError> {
    let mut entries = HashMap::new();
    let Some(mut input) = data else {
        return Ok(entries);
    };
    if input.len() > MAX_DATA_BYTES {
        return Err(GeoError::Capacity);
    }
    let mut count = 0;
    while let Some((&key, rest)) = input.split_first() {
        if key != 0x0a {
            return Err(GeoError::Invalid);
        }
        if entries.len() >= MAX_CATEGORIES {
            return Err(GeoError::Capacity);
        }
        input = rest;
        let bytes = bytes_field(&mut input)?;
        let (code, _) = category(bytes, geoip, |row| {
            count += 1;
            if count > MAX_ENTRIES {
                return Err(GeoError::Capacity);
            }
            validate(row)
        })?;
        let value = Category {
            bytes: bytes.into(),
            compiled: OnceLock::new(),
        };
        if entries.insert(code_key(code)?, value).is_some() {
            return Err(GeoError::Invalid);
        }
    }
    if entries.is_empty() {
        return Err(GeoError::Invalid);
    }
    Ok(entries)
}

// Decode numeric fields as u64 so an oversized varint cannot truncate into
// a valid type or prefix. Domain attributes do not filter a whole-category rule.
#[derive(Message)]
struct Domain {
    #[prost(uint64, tag = "1")]
    kind: u64,
    #[prost(string, tag = "2")]
    value: String,
}

pub struct GeoSite {
    full: HashSet<String>,
    suffix: HashSet<String>,
    patterns: Option<RegexSet>,
}

impl GeoSite {
    fn compile(bytes: &[u8]) -> Result<Self, GeoError> {
        let mut full = HashSet::new();
        let mut suffix = HashSet::new();
        let mut patterns = Vec::new();
        category(bytes, false, |row| {
            let domain = Domain::decode(row).map_err(|_| GeoError::Invalid)?;
            match domain.kind {
                0 => patterns.push(regex::escape(&domain.value)),
                1 => patterns.push(domain.value),
                2 | 3 => {
                    let name = &domain.value;
                    let name = name.strip_suffix('.').unwrap_or(name);
                    if name.is_empty() {
                        return Err(GeoError::Invalid);
                    }
                    let target = if domain.kind == 2 {
                        &mut suffix
                    } else {
                        &mut full
                    };
                    target.insert(name.to_ascii_lowercase());
                }
                _ => return Err(GeoError::Invalid),
            }
            Ok(())
        })?;
        let patterns = if patterns.is_empty() {
            None
        } else {
            // Proportional budgets bound total compiled size across all sets.
            Some(
                RegexSetBuilder::new(&patterns)
                    .case_insensitive(true)
                    .nest_limit(32)
                    .size_limit(patterns.len().min(256) * 32 * 1024)
                    .dfa_size_limit(patterns.len().min(32) * 4096)
                    .build()
                    .map_err(|_| GeoError::Regex)?,
            )
        };
        Ok(Self {
            full,
            suffix,
            patterns,
        })
    }

    pub fn matches(&self, name: &str) -> bool {
        if !crate::protocol::valid_domain(name) {
            return false;
        }
        let name = name.strip_suffix('.').unwrap_or(name);
        let lower;
        let name = if name.bytes().any(|b| b.is_ascii_uppercase()) {
            lower = name.to_ascii_lowercase();
            &lower
        } else {
            name
        };
        if self.full.contains(name) || self.patterns.as_ref().is_some_and(|set| set.is_match(name))
        {
            return true;
        }
        let mut part = name;
        loop {
            if self.suffix.contains(part) {
                return true;
            }
            let Some((_, next)) = part.split_once('.') else {
                return false;
            };
            part = next;
        }
    }
}

#[derive(Message)]
struct Cidr {
    #[prost(bytes, tag = "1")]
    ip: Vec<u8>,
    #[prost(uint64, tag = "2")]
    prefix: u64,
}

fn network(row: &[u8]) -> Result<IpNet, GeoError> {
    let cidr = Cidr::decode(row).map_err(|_| GeoError::Invalid)?;
    let addr = match cidr.ip.as_slice() {
        [a, b, c, d] => IpAddr::from([*a, *b, *c, *d]),
        bytes => IpAddr::from(<[u8; 16]>::try_from(bytes).map_err(|_| GeoError::Invalid)?),
    };
    let prefix = u8::try_from(cidr.prefix).map_err(|_| GeoError::Invalid)?;
    IpNet::new(addr, prefix).map_err(|_| GeoError::Invalid)
}

pub struct GeoIp {
    networks: Vec<IpNet>,
    reverse: bool,
}

impl GeoIp {
    fn compile(bytes: &[u8]) -> Result<Self, GeoError> {
        let mut networks = Vec::new();
        let (_, reverse) = category(bytes, true, |row| {
            networks.push(network(row)?);
            Ok(())
        })?;
        // Aggregate overlapping ranges before binary search. Otherwise a nested
        // subnet could mask a broader prefix that includes the queried address.
        let mut networks = IpNet::aggregate(&networks);
        networks.sort_unstable_by_key(IpNet::network);
        Ok(Self { networks, reverse })
    }

    pub fn matches(&self, addr: IpAddr) -> bool {
        let canonical = addr.to_canonical();
        (self.contains(addr) || (canonical != addr && self.contains(canonical))) != self.reverse
    }

    fn contains(&self, addr: IpAddr) -> bool {
        let end = self
            .networks
            .partition_point(|network| network.network() <= addr);
        end != 0 && self.networks[end - 1].contains(&addr)
    }
}

#[cfg(test)]
mod tests;
