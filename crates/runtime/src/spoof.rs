//! The platform the client presents itself as, for
//! `gateway-send.spoof-platform`.
//!
//! Discord ends a token the moment it speaks as another platform than the one
//! it signed in as: an Identify or API request whose `os` and `browser` differ
//! from its sign-in's loses the token within a second, however the session
//! got there and whatever its other requests carry. So a platform is chosen
//! for a sign-in, never for a session:
//!
//! - Requests without a token, which sign-ins are, present the platform asked
//!   for.
//! - A token speaks as what its sign-in presented from then on, in Identify and
//!   every API request, across launches and whatever is asked for since. One
//!   the client held before Sunbird saw it sign in takes the real platform.
//! - Asking for another platform while signed in changes nothing on the wire:
//!   the account is told that it takes a new sign-in.
//!
//! Only `os` and `browser` change; every other byte stays as Discord's client
//! wrote it, key order included. No token is kept: a sign-in is remembered by
//! a number made of its token's user id and issue time, never of its secret.

use std::{
   io::ErrorKind,
   ops::Range,
   path::PathBuf,
   sync::{
      Mutex,
      MutexGuard,
      OnceLock,
      PoisonError,
   },
};

use base64::{
   Engine as _,
   engine::general_purpose::{
      STANDARD,
      STANDARD_NO_PAD,
      URL_SAFE_NO_PAD,
   },
};

/// What the client presents itself as: `os`, unless kept, and `browser`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Platform {
   pub os:      Option<String>,
   pub browser: String,
}

/// How many sign-ins are remembered, the newest ones.
const MOST_SIGN_INS: usize = 32;
/// How far this device's clock may be ahead of Discord's, in seconds.
const CLOCKS_APART: u64 = 600;

/// When Discord issued `token`, in Unix seconds, from its middle part: four
/// bytes counting from 1970, or from 2011 in older tokens.
fn issued_at(token: &str) -> Option<u64> {
   const SINCE_2011: u64 = 1_293_840_000;
   let part = token.trim().split('.').nth(1)?;
   let bytes = URL_SAFE_NO_PAD.decode(part.trim_end_matches('=')).ok()?;
   let at = u64::from(u32::from_be_bytes(bytes.try_into().ok()?));
   Some(if at < SINCE_2011 { at + SINCE_2011 } else { at })
}

/// A sign-in, by the number of its token, and the platform it presented:
/// `None` for the real one.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SignIn {
   token:    u64,
   platform: Option<Platform>,
}

struct State {
   /// The platforms asked for, newest last, by request id.
   asked:      Vec<(u64, Platform)>,
   /// Whether the remembered sign-ins were read.
   loaded:     bool,
   /// Whether `sign_ins` holds some the file does not.
   unsaved:    bool,
   sign_ins:   Vec<SignIn>,
   /// The tokens in `sign_ins` whose platform was assumed before the
   /// remembered sign-ins were read, which may know better.
   /// By number, with their users.
   assumed:    Vec<(u64, u64)>,
   /// The platform a sign-in request presented, until its token shows up.
   #[expect(clippy::option_option, reason = "no sign-in is not the real platform")]
   signing_in: Option<Option<Platform>>,
   /// When that request went out, in Unix seconds.
   signing_at: u64,
   /// What each account's token speaks as, by its last request or Identify.
   spoken:     Vec<(u64, Option<Platform>)>,
}

impl State {
   const fn new() -> Self {
      Self {
         asked:      Vec::new(),
         loaded:     false,
         unsaved:    false,
         sign_ins:   Vec::new(),
         assumed:    Vec::new(),
         signing_in: None,
         signing_at: 0,
         spoken:     Vec::new(),
      }
   }

   /// The newest platform asked for, `None` for the real one.
   fn wanted(&self) -> Option<Platform> {
      self.asked.last().map(|(_, platform)| platform.clone())
   }

   /// What `user`'s token speaks as, once one of its requests went out.
   fn spoken(&self, user: u64) -> Option<&Option<Platform>> {
      self
         .spoken
         .iter()
         .find(|(own, _)| *own == user)
         .map(|(_, platform)| platform)
   }

   /// The platform `token` signed in as, and whether it was learnt just now,
   /// the first time the token showed up. `None` for a credential which is
   /// no user's token: those go out as the client wrote them.
   fn platform_of(&mut self, token: &str) -> Option<(Option<Platform>, bool)> {
      let (user, number) = sign_in_of(token)?;
      let known = self
         .sign_ins
         .iter()
         .find(|sign_in| sign_in.token == number)
         .map(|sign_in| sign_in.platform.clone());
      let learnt = known.is_none();
      // One in use is kept over ones that are not, without a write each time
      // two accounts take turns.
      if let Some(at) = self
         .sign_ins
         .iter()
         .position(|sign_in| sign_in.token == number)
         .filter(|at| self.sign_ins.len() - at > MOST_SIGN_INS / 2)
      {
         let in_use = self.sign_ins.remove(at);
         self.sign_ins.push(in_use);
         self.unsaved = true;
      }
      let platform = known.unwrap_or_else(|| {
         // A sign-in's token takes what its request presented. One Discord
         // handed a signed-in account in place of its old one takes what
         // that one spoke as. One the client held before any sign-in was
         // seen takes the real platform.
         // A sign-in that failed left no token, and one issued before it is
         // no token of it.
         let older = issued_at(token).is_some_and(|at| at + CLOCKS_APART < self.signing_at);
         let presented = if older { None } else { self.signing_in.take() };
         if presented.is_none() && !self.loaded {
            self.assumed.push((number, user));
         }
         let platform = presented
            .or_else(|| self.spoken(user).cloned())
            .unwrap_or(None);
         self.sign_ins.push(SignIn {
            token:    number,
            platform: platform.clone(),
         });
         let extra = self.sign_ins.len().saturating_sub(MOST_SIGN_INS);
         self.sign_ins.drain(..extra);
         platform
      });
      match self.spoken.iter_mut().find(|(own, _)| *own == user) {
         Some((_, spoken)) => spoken.clone_from(&platform),
         None => self.spoken.push((user, platform.clone())),
      }
      Some((platform, learnt))
   }

   /// Whether anything may go out as another platform than the real one: one
   /// is asked for, or a remembered sign-in presented one.
   fn engaged(&self) -> bool {
      !self.asked.is_empty()
         || self
            .sign_ins
            .iter()
            .any(|sign_in| sign_in.platform.is_some())
   }

   /// Puts the `read` sign-ins before the ones learnt since, which win unless
   /// their platform was only assumed.
   fn remember(&mut self, mut read: Vec<SignIn>) {
      for (token, user) in std::mem::take(&mut self.assumed) {
         let Some(old) = read.iter().find(|old| old.token == token) else {
            continue;
         };
         // What the account speaks as was taken from the assumed one, unless
         // a newer token of it spoke since.
         let latest = self
            .sign_ins
            .iter()
            .rposition(|new| new.token == token)
            .map(|at| self.sign_ins.remove(at));
         if let (Some(assumed), Some((_, spoken))) = (
            latest,
            self.spoken.iter_mut().find(|(own, _)| *own == user),
         ) && *spoken == assumed.platform
         {
            spoken.clone_from(&old.platform);
         }
      }
      read.retain(|old| self.sign_ins.iter().all(|new| new.token != old.token));
      read.append(&mut self.sign_ins);
      self.sign_ins = read;
   }

   /// Notes that `token` asks to sign out, so the account's next token is a
   /// sign-in like any other. What `token` itself speaks as stays remembered:
   /// the request can still fail or be dropped, and a live token must not
   /// change its platform.
   fn signing_out(&mut self, token: &str) {
      if let Some((user, _)) = sign_in_of(token) {
         self.spoken.retain(|(own, _)| *own != user);
      }
   }
}

static STATE: Mutex<State> = Mutex::new(State::new());
/// The file sign-ins are remembered in between launches.
static STORE: OnceLock<PathBuf> = OnceLock::new();

/// Remembers sign-ins in the file at `path` between launches; without it
/// they last as long as the process. Set before the client's first request,
/// which must know what its token signed in as.
pub fn remember_in(path: PathBuf) {
   let _ = STORE.set(path);
}

fn lock() -> MutexGuard<'static, State> {
   let mut state = STATE.lock().unwrap_or_else(PoisonError::into_inner);
   if !state.loaded
      && let Some(path) = STORE.get()
   {
      match std::fs::read_to_string(path) {
         Ok(text) => {
            state.loaded = true;
            match decode_sign_ins(&text) {
               Some(sign_ins) => {
                  log::info!("platform: sign-ins remembered: {}", sign_ins.len());
                  state.remember(sign_ins);
               },
               None => log::warn!("platform: the remembered sign-ins can't be read, none are used"),
            }
         },
         Err(err) if err.kind() == ErrorKind::NotFound => state.loaded = true,
         // Read again with the next request.
         Err(err) => log::warn!("platform: the remembered sign-ins can't be read yet: {err}"),
      }
   }
   state
}

/// Writes the sign-ins of `state` to the file, and whether that worked. While
/// the file could not be read it is left alone, since what it holds is not in
/// `state`.
fn save(state: &State) -> bool {
   let Some(path) = STORE.get() else {
      return true;
   };
   if !state.loaded {
      return false;
   }
   crate::atomic_file::replace(path, encode_sign_ins(&state.sign_ins).as_bytes())
      .inspect_err(|err| log::warn!("platform: the sign-ins can't be remembered: {err}"))
      .is_ok()
}

fn encode_sign_ins(sign_ins: &[SignIn]) -> String {
   let sign_ins = sign_ins
      .iter()
      .map(|sign_in| {
         serde_json::json!({
            "token": format!("{:016x}", sign_in.token),
            "os": sign_in.platform.as_ref().and_then(|platform| platform.os.clone()),
            "browser": sign_in.platform.as_ref().map(|platform| platform.browser.clone()),
         })
      })
      .collect::<Vec<_>>();
   serde_json::json!({ "v": 1, "sign_ins": sign_ins }).to_string()
}

fn decode_sign_ins(text: &str) -> Option<Vec<SignIn>> {
   let value = serde_json::from_str::<serde_json::Value>(text).ok()?;
   if value.get("v")?.as_u64()? != 1 {
      return None;
   }
   value
      .get("sign_ins")?
      .as_array()?
      .iter()
      .map(|sign_in| {
         let text = |key: &str| {
            sign_in
               .get(key)
               .and_then(serde_json::Value::as_str)
               .map(str::to_owned)
         };
         Some(SignIn {
            token:    u64::from_str_radix(&text("token")?, 16).ok()?,
            platform: text("browser").map(|browser| {
               Platform {
                  os: text("os"),
                  browser,
               }
            }),
         })
      })
      .collect()
}

fn name(platform: Option<&Platform>) -> String {
   platform.map_or_else(
      || "the real platform".to_owned(),
      |platform| {
         format!(
            "{} on {}",
            platform.browser,
            platform.os.as_deref().unwrap_or("the real os")
         )
      },
   )
}

/// Asks for `platform` under `id` until [`withdraw`]: sign-ins present it
/// from now on.
///
/// An account already signed in as another stays as it is, which the one
/// asking tells the user, since only it knows a pick made by hand from the
/// saved one a start asks for again.
pub fn ask(id: u64, platform: Platform) {
   let mut state = lock();
   let before = state.wanted();
   state.asked.retain(|(other, _)| *other != id);
   state.asked.push((id, platform));
   let wanted = state.wanted();
   drop(state);
   if before != wanted {
      log::info!(
         "platform: sign-ins present {} from now on",
         name(wanted.as_ref())
      );
   }
}

/// Stops asking for the platform asked for under `id`.
pub fn withdraw(id: u64) {
   let mut state = lock();
   let before = state.wanted();
   state.asked.retain(|(other, _)| *other != id);
   let wanted = state.wanted();
   drop(state);
   if before != wanted {
      log::info!(
         "platform: sign-ins present {} from now on",
         name(wanted.as_ref())
      );
   }
}

/// What the account in front presents: what its token signed in as, or what
/// a sign-in would present while nobody is signed in.
#[must_use]
pub fn current() -> Option<Platform> {
   // Nothing the client sends is changed there.
   if cfg!(target_os = "ios") {
      return REAL.get().cloned();
   }
   let front = crate::account::current_user();
   let state = lock();
   let presented = front.map_or_else(
      || state.wanted(),
      // One not heard of yet takes the real platform with its first request.
      |user| state.spoken(user).cloned().flatten(),
   );
   drop(state);
   presented.or_else(|| REAL.get().cloned())
}

/// Whether a request or an Identify may have to change before it leaves.
///
/// A platform which can't read what the client sends from its first moment
/// holds the client's requests back until it can, while this is true: one
/// which left as the client wrote it would end a token that signed in as
/// another platform.
#[must_use]
pub fn engaged() -> bool {
   lock().engaged()
}

/// The platform the client really runs on, as its first request told it.
static REAL: OnceLock<Platform> = OnceLock::new();

/// Learns the real platform from an `X-Super-Properties` `value` the client
/// wrote.
fn learn_real(value: &str) {
   if REAL.get().is_some() {
      return;
   }
   let Some(properties) =
      decode(value).and_then(|(_, json)| serde_json::from_str::<serde_json::Value>(&json).ok())
   else {
      return;
   };
   let text = |key: &str| {
      properties
         .get(key)
         .and_then(serde_json::Value::as_str)
         .map(str::to_owned)
   };
   if let Some(browser) = text("browser") {
      let real = Platform {
         os: text("os"),
         browser,
      };
      log::info!("platform: the client is {}", name(Some(&real)));
      let _ = REAL.set(real);
   }
}

/// The account `authorization` is a user's token of, `None` for every other
/// credential.
#[must_use]
pub fn account_of(authorization: &str) -> Option<u64> {
   sign_in_of(authorization).map(|(user, _)| user)
}

/// The account `token` signs in, and a number which tells its sign-in from
/// every other: read off the token's user id and issue time, the two parts
/// of it which are no secret. `None` for anything but a user's token; a
/// credential of an unknown format is never guessed at.
fn sign_in_of(token: &str) -> Option<(u64, u64)> {
   let mut parts = token.trim().splitn(3, '.');
   let (id, issued, _secret) = (parts.next()?, parts.next()?, parts.next()?);
   if id.len() > 28 || issued.is_empty() {
      return None;
   }
   let bytes = URL_SAFE_NO_PAD.decode(id.trim_end_matches('=')).ok()?;
   let user = std::str::from_utf8(&bytes).ok()?.parse().ok()?;
   // FNV-1a, which every build and machine computes the same.
   let number = id
      .bytes()
      .chain(*b".")
      .chain(issued.bytes())
      .fold(0xCBF2_9CE4_8422_2325_u64, |hash, byte| {
         (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01B3)
      });
   Some((user, number))
}

/// Whether a `POST` to `path` without a token signs an account in, and so
/// mints a token which takes the platform the request presented.
fn signs_in(path: &str) -> bool {
   path.starts_with("/auth/") || path.starts_with("/users/@me/remote-auth")
}

/// What `token` speaks as when that is not the real platform. A sign-in
/// seen for the first time is remembered from here on.
fn speaks_as(token: &str) -> Option<Platform> {
   let mut state = lock();
   let (platform, learnt) = state.platform_of(token)?;
   if learnt {
      log::info!(
         "platform: a new sign-in speaks as {}",
         name(platform.as_ref())
      );
      state.unsaved = true;
   }
   if state.unsaved {
      // Tried again with the next request while it does not work.
      state.unsaved = !save(&state);
   }
   platform
}

/// The `X-Super-Properties` a request for `method path` (under the API base)
/// goes out with in place of `super_properties`.
///
/// Given the `authorization` the client gave it, that is what its token
/// signed in as, or the platform asked for when it has none. `None` leaves
/// the request as it is.
#[must_use]
pub fn request(
   method: &str,
   path: &str,
   authorization: Option<&str>,
   super_properties: &str,
) -> Option<String> {
   let mut value = super_properties.to_owned();
   present(method, path, authorization, &mut [&mut value]).then_some(value)
}

/// `super_properties` with the `os` and `browser` of `platform`.
fn presenting(super_properties: &str, platform: &Platform) -> Option<String> {
   let (engine, json) = decode(super_properties)?;
   Some(engine.encode(with_platform(&json, object_at(&json, &[])?, platform)?))
}

/// Writes the platform a request speaks as into each of its
/// `X-Super-Properties`, which keep the rest of what they say. Whether any
/// changed.
fn present(
   method: &str,
   path: &str,
   authorization: Option<&str>,
   properties: &mut [&mut String],
) -> bool {
   if let Some(first) = properties.first() {
      learn_real(first);
   }
   let path = path.split('?').next().unwrap_or(path);
   let post = method.eq_ignore_ascii_case("POST");
   let token = authorization
      .map(str::trim)
      .filter(|value| !value.is_empty());
   let platform = token.map_or_else(
      || lock().wanted(),
      |token| {
         let platform = speaks_as(token);
         if post && path == "/auth/logout" {
            // The sign-out itself goes out like the rest of its sign-in.
            lock().signing_out(token);
         }
         platform
      },
   );
   // All of them or none, as which one goes out is decided later.
   let changed = platform.as_ref().and_then(|platform| {
      properties
         .iter()
         .map(|value| presenting(value, platform))
         .collect::<Option<Vec<_>>>()
   });
   let presented = changed.is_some();
   for (value, changed) in properties.iter_mut().zip(changed.into_iter().flatten()) {
      **value = changed;
   }
   if token.is_none() && post && signs_in(path) {
      // Properties that could not be changed present the real platform.
      let platform = platform.filter(|_| presented);
      log::info!("platform: signing in as {}", name(platform.as_ref()));
      let mut state = lock();
      state.signing_in = Some(platform);
      state.signing_at = std::time::SystemTime::now()
         .duration_since(std::time::UNIX_EPOCH)
         .map_or(0, |now| now.as_secs());
   }
   presented
}

/// Puts what [`request`] answers into `headers`, a request for `url`.
pub fn rewrite_headers(method: &str, url: &str, headers: &mut [(String, String)]) {
   let Some(path) = crate::discord::api_path(url) else {
      return;
   };
   let at = |name: &str| {
      headers
         .iter()
         .position(|(own, _)| own.eq_ignore_ascii_case(name))
   };
   // Any a plugin wrote in another case is changed too, since which one goes
   // out is decided later.
   if at("x-super-properties").is_none() {
      return;
   }
   let authorization = at("authorization").map(|at| headers[at].1.clone());
   let mut properties = headers
      .iter_mut()
      .filter(|(name, _)| name.eq_ignore_ascii_case("x-super-properties"))
      .map(|(_, value)| value)
      .collect::<Vec<_>>();
   present(method, path, authorization.as_deref(), &mut properties);
}

/// The account an Identify signs in. `None` for every other frame, and for
/// an Identify whose credential is no user's token.
#[must_use]
pub fn identifies(frame: &str) -> Option<u64> {
   if !frame.contains("\"properties\"") || op(frame)? != 2 {
      return None;
   }
   let token = string_at(frame, &["d"], "token")?;
   account_of(&frame[token.start + 1..token.end - 1])
}

/// An Identify presenting what its token signed in as, changing only the
/// two property values. `None` for every other frame, and for an Identify
/// of the real platform.
#[must_use]
pub fn frame(frame: &str) -> Option<String> {
   if !frame.contains("\"properties\"") || op(frame)? != 2 {
      return None;
   }
   let token = string_at(frame, &["d"], "token")?;
   let Some(platform) = speaks_as(&frame[token.start + 1..token.end - 1]) else {
      log::info!("platform: Identify as the real platform");
      return None;
   };
   let Some(edited) = object_at(frame, &["d", "properties"])
      .and_then(|properties| with_platform(frame, properties, &platform))
   else {
      log::error!(
         "platform: an Identify has no os and browser to change, it goes out as the client wrote \
          it"
      );
      return None;
   };
   log::info!("platform: Identify as {}", name(Some(&platform)));
   Some(edited)
}

/// The span of the string value of `key` in the object at `path`.
fn string_at(json: &str, path: &[&str], key: &str) -> Option<Range<usize>> {
   members(json, object_at(json, path)?)?
      .into_iter()
      .find(|(name, value)| &json[name.clone()] == key && json[value.clone()].starts_with('"'))
      .map(|(_, value)| value)
}

/// `json` with each span of `edits` replaced by its text.
fn apply(json: &str, mut edits: Vec<(Range<usize>, String)>) -> String {
   edits.sort_by_key(|(at, _)| std::cmp::Reverse(at.start));
   let mut out = json.to_owned();
   for (at, text) in edits {
      out.replace_range(at, &text);
   }
   out
}

/// The base64 engine `value` was written with, and its JSON.
fn decode(value: &str) -> Option<(&'static base64::engine::GeneralPurpose, String)> {
   let value = value.trim();
   let padded = value.ends_with('=') || value.len() % 4 == 0;
   let engine = if padded { &STANDARD } else { &STANDARD_NO_PAD };
   Some((engine, String::from_utf8(engine.decode(value).ok()?).ok()?))
}

fn platform_edits(
   json: &str,
   object: Range<usize>,
   platform: &Platform,
) -> Option<Vec<(Range<usize>, String)>> {
   let members = members(json, object)?;
   let value_of = |key: &str| {
      members
         .iter()
         .find(|(name, _)| json[name.clone()] == *key)
         .map(|(_, value)| value.clone())
   };
   let text_at = |key: &str| value_of(key).filter(|at| json[at.clone()].starts_with('"'));
   let mut edits = vec![(text_at("browser")?, json_string(&platform.browser))];
   if let Some(os) = &platform.os {
      edits.push((text_at("os")?, json_string(os)));
   }

   Some(edits)
}

/// `json` with the object at `object` presenting `platform`, every other byte
/// as it was.
fn with_platform(json: &str, object: Range<usize>, platform: &Platform) -> Option<String> {
   Some(apply(json, platform_edits(json, object, platform)?))
}

fn json_string(text: &str) -> String {
   serde_json::to_string(text).unwrap_or_else(|_| String::from("\"\""))
}

/// The frame's `op`, read without parsing the rest.
fn op(frame: &str) -> Option<u64> {
   let object = object_at(frame, &[])?;
   members(frame, object)?
      .into_iter()
      .find(|(name, _)| &frame[name.clone()] == "op")
      .and_then(|(_, value)| frame[value].trim().parse().ok())
}

/// The span, braces included, of the object reached from the top one by
/// `path`'s keys.
fn object_at(json: &str, path: &[&str]) -> Option<Range<usize>> {
   let start = skip_space(json.as_bytes(), 0);
   let mut object = start..value_end(json.as_bytes(), start)?;
   for key in path {
      object = members(json, object)?
         .into_iter()
         .find(|(name, _)| json[name.clone()] == **key)
         .map(|(_, value)| value)?;
   }
   json
      .as_bytes()
      .get(object.start)
      .is_some_and(|&b| b == b'{')
      .then_some(object)
}

/// The members of the object spanning `object`: each key's text between its
/// quotes and its value's span.
fn members(json: &str, object: Range<usize>) -> Option<Vec<(Range<usize>, Range<usize>)>> {
   let bytes = json.as_bytes();
   if bytes.get(object.start) != Some(&b'{') {
      return None;
   }
   let mut out = Vec::new();
   let mut at = skip_space(bytes, object.start + 1);
   if bytes.get(at) == Some(&b'}') {
      return Some(out);
   }
   loop {
      if bytes.get(at) != Some(&b'"') {
         return None;
      }
      let key_end = string_end(bytes, at)?;
      let key = at + 1..key_end - 1;
      at = skip_space(bytes, key_end);
      if bytes.get(at) != Some(&b':') {
         return None;
      }
      let value_start = skip_space(bytes, at + 1);
      let value_end = value_end(bytes, value_start)?;
      out.push((key, value_start..value_end));
      at = skip_space(bytes, value_end);
      match bytes.get(at) {
         Some(b',') => at = skip_space(bytes, at + 1),
         Some(b'}') if at + 1 == object.end => return Some(out),
         _ => return None,
      }
   }
}

fn skip_space(bytes: &[u8], mut at: usize) -> usize {
   while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
      at += 1;
   }
   at
}

/// The index past the string whose opening quote is at `at`.
fn string_end(bytes: &[u8], at: usize) -> Option<usize> {
   let mut i = at + 1;
   while let Some(&b) = bytes.get(i) {
      match b {
         b'\\' => i += 2,
         b'"' => return Some(i + 1),
         _ => i += 1,
      }
   }
   None
}

/// The index past the value that starts at `at`.
fn value_end(bytes: &[u8], at: usize) -> Option<usize> {
   match *bytes.get(at)? {
      b'"' => string_end(bytes, at),
      b'{' | b'[' => {
         let mut depth = 0_usize;
         let mut i = at;
         while let Some(&b) = bytes.get(i) {
            match b {
               b'"' => {
                  i = string_end(bytes, i)?;
                  continue;
               },
               b'{' | b'[' => depth += 1,
               b'}' | b']' => {
                  depth -= 1;
                  if depth == 0 {
                     return Some(i + 1);
                  }
               },
               _ => {},
            }
            i += 1;
         }
         None
      },
      _ => {
         let mut i = at;
         while bytes
            .get(i)
            .is_some_and(|&b| !matches!(b, b',' | b'}' | b']') && !b.is_ascii_whitespace())
         {
            i += 1;
         }
         (i > at).then_some(i)
      },
   }
}

#[cfg(test)]
mod tests {
   use super::*;

   fn platform(os: &str, browser: &str) -> Platform {
      Platform {
         os:      Some(os.to_owned()),
         browser: browser.to_owned(),
      }
   }

   /// A token of `user`, issued at `issued`, with a secret which no test
   /// reads.
   fn token(user: u64, issued: &str) -> String {
      format!(
         "{}.{issued}.fixture",
         URL_SAFE_NO_PAD.encode(user.to_string())
      )
   }

   fn properties(os: &str, browser: &str) -> String {
      STANDARD.encode(format!(
         r#"{{"os":"{os}","browser":"{browser}","release_channel":"stable","client_build_number":7}}"#
      ))
   }

   #[test]
   fn a_token_keeps_the_platform_its_sign_in_presented() {
      let mut state = State::new();
      let console = platform("Playstation", "Discord Embedded");
      let mobile = platform("Android", "Discord Android");
      let first = token(1, "a");
      // Held before any sign-in was seen: the real platform.
      assert_eq!(state.platform_of(&first), Some((None, true)));
      assert_eq!(state.platform_of(&first), Some((None, false)));
      // A sign-in's token takes what the sign-in presented, once.
      state.signing_in = Some(Some(console.clone()));
      let second = token(2, "a");
      assert_eq!(
         state.platform_of(&second),
         Some((Some(console.clone()), true))
      );
      assert_eq!(state.signing_in, None);
      // Whatever is asked for since, and whoever signs in next.
      state.asked.push((7, mobile.clone()));
      state.signing_in = Some(Some(mobile.clone()));
      assert_eq!(
         state.platform_of(&second),
         Some((Some(console.clone()), false))
      );
      assert_eq!(state.platform_of(&first), Some((None, false)));
      assert_eq!(
         state.signing_in,
         Some(Some(mobile.clone())),
         "a known token is no sign-in"
      );
      let third = token(3, "a");
      assert_eq!(
         state.platform_of(&third),
         Some((Some(mobile.clone()), true))
      );
      assert_eq!(state.spoken(2), Some(&Some(console.clone())));
      assert_eq!(state.spoken(3), Some(&Some(mobile)));
      assert_eq!(state.spoken(4), None);
      // The same account signing in again is another sign-in.
      state.signing_in = Some(None);
      assert_eq!(state.platform_of(&token(2, "b")), Some((None, true)));
      assert_eq!(
         state.platform_of(&second),
         Some((Some(console), false)),
         "the older sign-in is still what it was"
      );
   }

   #[test]
   fn only_another_platform_than_the_real_one_engages() {
      let mut state = State::new();
      assert!(!state.engaged());
      // Tokens of the real platform go out as the client wrote them.
      assert_eq!(state.platform_of(&token(1, "a")), Some((None, true)));
      assert!(!state.engaged());
      // A platform asked for may be what the next sign-in presents.
      state.asked.push((7, platform("Xbox", "Discord Embedded")));
      assert!(state.engaged());
      state.asked.clear();
      assert!(!state.engaged());
      // A sign-in which presented one speaks as it whatever is asked for.
      state.signing_in = Some(Some(platform("Xbox", "Discord Embedded")));
      assert!(state.platform_of(&token(2, "a")).is_some());
      assert!(state.engaged());
      // Asking to sign out changes nothing for a token that may live on.
      state.signing_out(&token(2, "a"));
      assert!(state.engaged());
      assert_eq!(
         state.platform_of(&token(2, "a")),
         Some((Some(platform("Xbox", "Discord Embedded")), false))
      );
   }

   #[test]
   fn sign_ins_read_late_do_not_replace_newer_ones() {
      let console = platform("Xbox", "Discord Embedded");
      let mut state = State::new();
      state.signing_in = Some(Some(console.clone()));
      state.platform_of(&token(1, "a"));
      let (_, known) = sign_in_of(&token(1, "a")).unwrap();
      let sign_in = |token| {
         SignIn {
            token,
            platform: None,
         }
      };
      state.remember(vec![sign_in(5), sign_in(known)]);
      let kept = state.sign_ins.iter().map(|sign_in| sign_in.token).collect::<Vec<_>>();
      assert_eq!(kept, [5, known]);
      assert_eq!(state.platform_of(&token(1, "a")), Some((Some(console), false)));
   }

   #[test]
   fn a_token_discord_hands_a_signed_in_account_speaks_as_the_one_it_replaces() {
      let mut state = State::new();
      let console = platform("Xbox", "Discord Embedded");
      state.signing_in = Some(Some(console.clone()));
      assert_eq!(
         state.platform_of(&token(1, "a")),
         Some((Some(console.clone()), true))
      );
      assert_eq!(
         state.platform_of(&token(1, "b")),
         Some((Some(console.clone()), true))
      );
      // Another account never borrows it.
      assert_eq!(state.platform_of(&token(2, "a")), Some((None, true)));
      assert_eq!(
         state.platform_of(&token(1, "c")),
         Some((Some(console), true))
      );
      state.signing_in = Some(None);
      assert_eq!(state.platform_of(&token(3, "a")), Some((None, true)));
      // Signed out, the account's next token is a sign-in like any other.
      state.signing_out(&token(3, "a"));
      assert_eq!(state.spoken(3), None);
      assert_eq!(state.platform_of(&token(3, "b")), Some((None, true)));
   }

   #[test]
   fn only_user_tokens_are_told_apart_and_never_by_their_secret() {
      let (user, number) = sign_in_of("MQ.issued.secret").unwrap();
      assert_eq!(user, 1);
      assert_eq!(sign_in_of("MQ.issued.other-secret"), Some((1, number)));
      assert_eq!(sign_in_of(" MQ.issued.secret "), Some((1, number)));
      assert_ne!(sign_in_of("MQ.later.secret"), Some((1, number)));
      assert_ne!(sign_in_of("Mg.issued.secret").unwrap().1, number);
      for other in [
         "",
         "not-a-token",
         "MQ.issued",
         "MQ..secret",
         "mfa.issued.secret",
         "Bearer MQ.issued.secret",
         "Bot MQ.issued.secret",
      ] {
         assert_eq!(sign_in_of(other), None, "{other}");
      }
      let mut state = State::new();
      assert_eq!(state.platform_of("Bearer abc"), None);
      assert_eq!(state.sign_ins.len(), 0);
   }

   #[test]
   fn only_an_identify_names_the_account_it_signs_in() {
      let identify = |token: &str| {
         format!(
            r#"{{"op":2,"d":{{"token":"{token}","properties":{{"os":"Linux","browser":"Discord Client"}}}}}}"#
         )
      };
      assert_eq!(identifies(&identify("MTAw.issued.secret")), Some(100));
      assert_eq!(identifies(&identify("MjAw.issued.secret")), Some(200));
      assert_eq!(identifies(&identify("Bot abc")), None);
      // A Resume holds a token too, and so may a session kept in the back.
      assert_eq!(
         identifies(r#"{"op":6,"d":{"token":"MTAw.issued.secret","session_id":"s","seq":1}}"#),
         None
      );
      assert_eq!(identifies(r#"{"op":3,"d":{"properties":{}}}"#), None);
   }

   #[test]
   fn sign_ins_are_remembered_between_launches_the_newest_ones() {
      let mut state = State::new();
      let console = platform("Playstation", "Discord Embedded");
      state.signing_in = Some(Some(console.clone()));
      state.platform_of(&token(1, "a"));
      state.signing_in = Some(Some(Platform {
         os:      None,
         browser: "Discord Embedded".to_owned(),
      }));
      state.platform_of(&token(2, "a"));
      state.platform_of(&token(3, "a"));
      let text = encode_sign_ins(&state.sign_ins);
      assert!(!text.contains("fixture"), "{text}");
      assert_eq!(decode_sign_ins(&text), Some(state.sign_ins.clone()));
      let mut next = State::new();
      next.sign_ins = decode_sign_ins(&text).unwrap();
      assert_eq!(
         next.platform_of(&token(1, "a")),
         Some((Some(console), false))
      );
      assert_eq!(next.platform_of(&token(3, "a")), Some((None, false)));
      for unreadable in [
         "",
         "{}",
         r#"{"v":2,"sign_ins":[]}"#,
         r#"{"v":1,"sign_ins":[{"token":"x"}]}"#,
      ] {
         assert_eq!(decode_sign_ins(unreadable), None, "{unreadable}");
      }
      assert_eq!(
         decode_sign_ins(r#"{"v":1,"sign_ins":[]}"#),
         Some(Vec::new())
      );
      for user in 10..10 + 2 * u64::try_from(MOST_SIGN_INS).unwrap() {
         state.platform_of(&token(user, "a"));
      }
      assert_eq!(state.sign_ins.len(), MOST_SIGN_INS);
      assert_eq!(
         state.sign_ins.last().map(|sign_in| sign_in.token),
         sign_in_of(&token(9 + 2 * u64::try_from(MOST_SIGN_INS).unwrap(), "a"))
            .map(|(_, number)| number)
      );
   }

   /// The one test which goes through the process-wide state, as the hooks
   /// do.
   #[test]
   #[expect(
      clippy::too_many_lines,
      reason = "one test owns the process-wide state from start to end"
   )]
   fn the_wire_carries_what_each_token_signed_in_as() {
      let native = properties("Linux", "Discord Client");
      let named = |value: Option<String>| {
         value.map(|value| {
            let json = String::from_utf8(STANDARD.decode(value).unwrap()).unwrap();
            let all = serde_json::from_str::<serde_json::Value>(&json).unwrap();
            assert_eq!(all["release_channel"], "stable");
            assert_eq!(all["client_build_number"], 7);
            format!(
               "{}/{}",
               all["os"].as_str().unwrap(),
               all["browser"].as_str().unwrap()
            )
         })
      };
      let held = token(9001, "held");
      // Nothing asked for: sign-ins and a token held before stay as they are.
      assert_eq!(request("POST", "/auth/login", None, &native), None);
      assert_eq!(request("GET", "/users/@me", Some(&held), &native), None);
      ask(900, platform("Playstation", "Discord Embedded"));
      assert_eq!(
         named(request("GET", "/experiments", None, &native)).as_deref(),
         Some("Playstation/Discord Embedded")
      );
      assert_eq!(
         request("GET", "/users/@me", Some(&held), &native),
         None,
         "the token held before stays real"
      );
      assert_eq!(
         named(request("POST", "/auth/login?x=1", None, &native)).as_deref(),
         Some("Playstation/Discord Embedded")
      );
      // Another platform is asked for while the sign-in is under way.
      ask(901, platform("Android", "Discord Android"));
      withdraw(900);
      let fresh = token(9002, "fresh");
      let identify = format!(
         r#"{{"op":2,"d":{{"token":"{fresh}","properties":{{"os":"Linux","browser":"Discord Client","design_id":0}},"compress":false}}}}"#
      );
      assert_eq!(
         frame(&identify).unwrap(),
         identify.replace(
            r#""os":"Linux","browser":"Discord Client""#,
            r#""os":"Playstation","browser":"Discord Embedded""#
         )
      );
      assert_eq!(
         named(request("GET", "/users/@me", Some(&fresh), &native)).as_deref(),
         Some("Playstation/Discord Embedded")
      );
      assert_eq!(
         named(request("GET", "/experiments", None, &native)).as_deref(),
         Some("Android/Discord Android")
      );
      // Resume and every other frame are the client's own.
      assert_eq!(
         frame(&format!(
            r#"{{"op":6,"d":{{"token":"{fresh}","session_id":"s","seq":1}}}}"#
         )),
         None
      );
      assert_eq!(frame(r#"{"op":3,"d":{"properties":{}}}"#), None);
      assert_eq!(
         frame(&identify.replace(&fresh, &held)),
         None,
         "the real platform"
      );
      let mut headers = vec![
         ("Authorization".to_owned(), fresh.clone()),
         ("X-Super-Properties".to_owned(), native.clone()),
      ];
      rewrite_headers("GET", "https://discord.com/api/v9/users/@me", &mut headers);
      assert_eq!(headers[0].1, fresh);
      assert_eq!(
         named(Some(headers[1].1.clone())).as_deref(),
         Some("Playstation/Discord Embedded")
      );
      // The sign-out goes out as its sign-in did, and so does what the token
      // still sends after it, since a sign-out can fail.
      assert_eq!(
         named(request("POST", "/auth/logout", Some(&fresh), &native)).as_deref(),
         Some("Playstation/Discord Embedded")
      );
      withdraw(901);
      assert_eq!(
         named(request("GET", "/users/@me", Some(&fresh), &native)).as_deref(),
         Some("Playstation/Discord Embedded")
      );
      assert_eq!(request("GET", "/experiments", None, &native), None);

      // Each of two headers keeps the rest of its own properties.
      ask(902, platform("Xbox", "Discord Embedded"));
      let canary = STANDARD
         .encode(r#"{"os":"Linux","browser":"Discord Client","release_channel":"canary"}"#);
      let mut headers = vec![
         ("X-Super-Properties".to_owned(), native.clone()),
         ("x-super-properties".to_owned(), canary),
      ];
      rewrite_headers("GET", "https://discord.com/api/v9/experiments", &mut headers);
      assert_eq!(
         named(Some(headers[0].1.clone())).as_deref(),
         Some("Xbox/Discord Embedded")
      );
      let second = String::from_utf8(STANDARD.decode(&headers[1].1).unwrap()).unwrap();
      assert_eq!(
         second,
         r#"{"os":"Xbox","browser":"Discord Embedded","release_channel":"canary"}"#
      );
      // A sign-in whose properties can't be changed presents the real
      // platform, and so does its token.
      assert_eq!(request("POST", "/auth/login", None, "no properties"), None);
      assert_eq!(
         request("GET", "/users/@me", Some(&token(77, "a")), &native),
         None
      );
      // One of two that can't be changed keeps both as they are.
      let partial = STANDARD.encode(r#"{"browser":"Discord Client"}"#);
      let mut headers = vec![
         ("X-Super-Properties".to_owned(), native.clone()),
         ("x-super-properties".to_owned(), partial.clone()),
      ];
      rewrite_headers("GET", "https://discord.com/api/v9/experiments", &mut headers);
      assert_eq!([&headers[0].1, &headers[1].1], [&native, &partial]);
      withdraw(902);
   }

   #[test]
   fn a_token_issued_before_a_sign_in_is_not_its_token() {
      let console = platform("Xbox", "Discord Embedded");
      let issued = |at: u32| URL_SAFE_NO_PAD.encode(at.to_be_bytes());
      let now = 1_797_000_000_u32;
      assert_eq!(issued_at(&token(1, &issued(now))), Some(now.into()));
      assert_eq!(
         issued_at(&token(1, &issued(now - 1_293_840_000))),
         Some(now.into()),
         "counted from 2011"
      );
      let mut state = State::new();
      state.signing_in = Some(Some(console.clone()));
      state.signing_at = now.into();
      let held = token(1, &issued(now - 86_400));
      assert_eq!(state.platform_of(&held), Some((None, true)));
      let minted = token(2, &issued(now + 1));
      assert_eq!(state.platform_of(&minted), Some((Some(console), true)));
   }

   #[test]
   fn a_token_in_use_is_not_the_one_forgotten() {
      let mut state = State::new();
      state.signing_in = Some(Some(platform("Xbox", "Discord Embedded")));
      let used = token(1, "a");
      state.platform_of(&used);
      for user in 2..2 + 3 * MOST_SIGN_INS as u64 {
         state.platform_of(&token(user, "a"));
         let kept = state.platform_of(&used);
         assert!(matches!(kept, Some((Some(_), false))), "after {user}");
      }
      assert_eq!(state.sign_ins.len(), MOST_SIGN_INS);
   }

   #[test]
   fn a_platform_assumed_before_the_sign_ins_were_read_gives_way_to_them() {
      let console = platform("Xbox", "Discord Embedded");
      let number = |token: &str| sign_in_of(token).unwrap().1;
      let (held, fresh) = (token(1, "a"), token(2, "a"));
      let mut state = State::new();
      assert_eq!(state.platform_of(&held), Some((None, true)), "assumed");
      state.signing_in = Some(None);
      assert_eq!(state.platform_of(&fresh), Some((None, true)), "presented");
      let saved = |token: &str| {
         SignIn {
            token:    number(token),
            platform: Some(console.clone()),
         }
      };
      state.loaded = true;
      state.remember(vec![saved(&held), saved(&fresh)]);
      assert_eq!(state.spoken(1), Some(&Some(console.clone())));
      assert_eq!(state.spoken(2), Some(&None));
      assert_eq!(state.platform_of(&held), Some((Some(console.clone()), false)));
      assert_eq!(state.platform_of(&fresh), Some((None, false)));
   }

   #[test]
   fn only_platform_fields_change_even_with_adjacent_trailing_client_properties() {
      let json =
         r#"{"os":"Linux","browser":"Discord Client","design_id":0,"os_version_is_release":true}"#;
      let edited =
         with_platform(json, 0..json.len(), &platform("Android", "Discord Android")).unwrap();
      assert_eq!(
         edited,
         r#"{"os":"Android","browser":"Discord Android","design_id":0,"os_version_is_release":true}"#
      );
      let kept = Platform {
         os:      None,
         browser: "Discord Embedded".to_owned(),
      };
      assert_eq!(
         with_platform(json, 0..json.len(), &kept).unwrap(),
         r#"{"os":"Linux","browser":"Discord Embedded","design_id":0,"os_version_is_release":true}"#
      );
      assert_eq!(with_platform(r#"{"os":"Linux"}"#, 0..14, &kept), None);
   }

   #[test]
   fn reads_members_around_nested_values_and_spaces() {
      let json = r#" { "a" : [1, {"b":"}"}] , "c":"d\"e", "f": {"g": 2} } "#;
      let object = object_at(json, &[]).unwrap();
      let keys = members(json, object)
         .unwrap()
         .into_iter()
         .map(|(key, value)| (json[key].to_owned(), json[value].to_owned()))
         .collect::<Vec<_>>();
      assert_eq!(keys, [
         ("a".to_owned(), r#"[1, {"b":"}"}]"#.to_owned()),
         ("c".to_owned(), r#""d\"e""#.to_owned()),
         ("f".to_owned(), r#"{"g": 2}"#.to_owned()),
      ]);
      assert_eq!(&json[object_at(json, &["f"]).unwrap()], r#"{"g": 2}"#);
      assert_eq!(op(r#"{"d":{"op":9},"op": 2 }"#), Some(2));
   }
}
