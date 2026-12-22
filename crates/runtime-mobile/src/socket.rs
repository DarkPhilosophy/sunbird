//! `READY`, which Phoenix's gateway session applies itself and never passes
//! through the registry, and `READY_SUPPLEMENTAL`. Both are read off the
//! host's `@ws` events, where Java hands Rust each inflated gateway message.
//!
//! The other way, Rust hands Java each gateway message as the body of a
//! `WebSocket.sendText` call, where [`sending`] has an Identify present the
//! platform its token signed in as.

use std::sync::{
   Mutex,
   OnceLock,
   PoisonError,
};

use memchr::memmem;
use phoenix_runtime::gateway;
use phoenix_sigs::registry::EventId;
use phoenix_wire::{
   Dispatch,
   DispatchEvent,
   HostCall,
   decode_dispatch,
   edit_frames,
};
use serde::{
   Deserialize,
   Serialize,
};
use serde_json::{
   Map,
   Value,
   value::RawValue,
};

use crate::{
   bridge::{
      self,
      Action,
      Sink,
   },
   host::{
      Event,
      Method,
   },
};

/// Discord's gateway JSON is compact, so `READY` and `READY_SUPPLEMENTAL` hold
/// this prefix and other frames are skipped with one scan.
const READY_PREFIX: &[u8] = br#""t":"READY"#;
const SUPPLEMENTAL_TAG: &[u8] = br#""t":"READY_SUPPLEMENTAL""#;
/// The message with which a socket takes up its session again.
const RESUMED_TAG: &[u8] = br#""t":"RESUMED""#;
/// How many gateway sockets are delivered to at most: one an account, and
/// the ones before a reconnect until newer ones take their place.
const MAX_SOCKETS: usize = 4;

/// The start of an `@ws` frame, up to its message, of each gateway socket
/// which started or resumed a session.
static SOCKETS: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());

/// A dispatch as Discord sends one, without a sequence number.
#[derive(Serialize)]
struct Delivered<'a> {
   op: u8,
   s:  Option<u64>,
   t:  &'a str,
   d:  &'a RawValue,
}

/// Hands each gateway socket a dispatch of `event` with `data` as its `d`,
/// as one more message from Discord, so a queued event runs now instead of
/// before the next one Discord sends. It carries no sequence number, so
/// heartbeats and resumes keep Discord's.
pub fn deliver(event: &str, data: &str) {
   let sockets = SOCKETS
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .clone();
   if sockets.is_empty() {
      return;
   }
   let Ok(data) = RawValue::from_string(data.to_owned()) else {
      return;
   };
   let Ok(message) = serde_json::to_vec(&Delivered {
      op: 0,
      s:  None,
      t:  event,
      d:  &data,
   }) else {
      return;
   };
   for mut frame in sockets {
      frame.extend_from_slice(&message);
      bridge::dispatch_deferred(frame);
   }
}

/// Remembers the sockets whose messages among `items` start or resume a
/// session, which are the ones open now.
fn note_sockets(frame: &[u8], items: &[Dispatch<'_>], ws: Option<u16>) {
   for item in items {
      let DispatchEvent::Host { event, body, .. } = item.event else {
         continue;
      };
      if ws.is_some_and(|number| event != number) {
         continue;
      }
      let opens = memmem::find(body, READY_PREFIX).is_some()
         || memmem::find(body, RESUMED_TAG).is_some();
      let head = &frame[item.offset..item.offset + item.len - body.len()];
      let mut sockets = SOCKETS.lock().unwrap_or_else(PoisonError::into_inner);
      // The one heard from last goes last, so a closed socket makes room
      // before one that is still open.
      if !opens && sockets.iter().all(|known| known != head) {
         continue;
      }
      sockets.retain(|known| known != head);
      sockets.push(head.to_vec());
      if sockets.len() > MAX_SOCKETS {
         sockets.remove(0);
      }
   }
}

#[derive(Deserialize)]
struct Message<'a> {
   #[serde(borrow)]
   t: Option<&'a str>,
   #[serde(borrow)]
   d: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Ready<'a> {
   #[serde(borrow)]
   user: &'a RawValue,
}

#[derive(Deserialize, Serialize)]
struct User {
   #[serde(default)]
   flags:        u64,
   #[serde(default)]
   public_flags: u64,
   #[serde(flatten)]
   rest:         Map<String, Value>,
}

fn with_staff(data: &str) -> Option<String> {
   const STAFF: u64 = 1;

   let user = serde_json::from_str::<Ready<'_>>(data).ok()?.user.get();
   let mut parsed = serde_json::from_str::<User>(user).ok()?;
   parsed.flags |= STAFF;
   parsed.public_flags |= STAFF;
   let marked = serde_json::to_string(&parsed).ok()?;

   let start = user.as_ptr().addr() - data.as_ptr().addr();
   Some([&data[..start], &marked, &data[start + user.len()..]].concat())
}

/// Whether an `invoke` frame starting with `head` sends a gateway message.
pub fn wants(head: &[u8]) -> bool {
   let target = crate::host::table().and_then(|host| host.call(Method::WebSocketSendText));
   target.is_some() && HostCall::target(head) == target
}

/// Has the Identify in `frame`, a `WebSocket.sendText` call, present the
/// platform its token signed in as: Discord ends a token which speaks as
/// another platform than its sign-in did. Every other message goes out as
/// it is, and so does an Identify of the real platform. The Identify holds
/// the token, so nothing of it is ever logged.
pub fn sending(frame: &[u8]) -> Action {
   // Every gateway message passes here, and only an Identify has these.
   if memmem::find(frame, br#""properties""#).is_none() {
      return Action::Pass;
   }
   let Ok(mut call) = HostCall::decode(frame) else {
      return Action::Pass;
   };
   let Ok(message) = std::str::from_utf8(&call.body) else {
      return Action::Pass;
   };
   // The client identifies an account as it brings that one to the front.
   if let Some(user) = phoenix_runtime::spoof::identifies(message) {
      crate::front::is(user);
   }
   let Some(identify) = phoenix_runtime::spoof::frame(message) else {
      return Action::Pass;
   };
   call.body = identify.into_bytes();
   Action::Replace(bridge::reencoded(frame, &call))
}

pub struct Socket;

impl Sink for Socket {
   fn ops(&self, _batch: &[u8]) -> Action {
      Action::Pass
   }

   fn dispatch(&self, frame: &[u8]) -> Action {
      static READY: OnceLock<Option<EventId>> = OnceLock::new();
      static READY_SUPPLEMENTAL: OnceLock<Option<EventId>> = OnceLock::new();

      let ready = *READY.get_or_init(|| gateway::event("READY"));
      let supplemental = *READY_SUPPLEMENTAL.get_or_init(|| gateway::event("READY_SUPPLEMENTAL"));
      // iOS has no native staff hook, so the flag rides in on READY instead.
      let staff = cfg!(target_os = "ios") && phoenix_runtime::staff_enabled();
      let want_ready = staff || ready.is_some_and(gateway::listened);
      let want_supplemental = supplemental.is_some_and(gateway::listened);
      let has_ready = memmem::find(frame, READY_PREFIX).is_some();
      if !has_ready && memmem::find(frame, RESUMED_TAG).is_none() {
         return Action::Pass;
      }
      let Ok(items) = decode_dispatch(frame) else {
         return Action::Pass;
      };
      // Before the host names load, the body alone tells a gateway message.
      let ws = crate::host::table().and_then(|host| host.event(Event::Ws));
      note_sockets(frame, &items, ws);
      if !(want_ready || want_supplemental) || !has_ready {
         return Action::Pass;
      }
      let edits = items
         .iter()
         .filter_map(|item| {
            let DispatchEvent::Host { event, body, .. } = item.event else {
               return None;
            };
            if ws.is_some_and(|number| event != number) {
               return None;
            }
            // Either one runs to megabytes, so only the one wanted is parsed.
            let is_supplemental = memmem::find(body, SUPPLEMENTAL_TAG).is_some();
            let wanted = if is_supplemental {
               want_supplemental
            } else {
               want_ready
            };
            if !wanted {
               return None;
            }
            let message = serde_json::from_slice::<Message<'_>>(body).ok()?;
            let (event, is_ready) = match message.t {
               Some("READY") => (ready?, true),
               Some("READY_SUPPLEMENTAL") => (supplemental?, false),
               _ => return None,
            };
            let data = message.d?.get();
            let intercepted = gateway::intercept_ahead(event, data);
            let marked = (is_ready && staff)
               .then(|| with_staff(intercepted.as_deref().unwrap_or(data)))
               .flatten();
            let json = marked.or(intercepted)?;
            let start = data.as_ptr().addr() - body.as_ptr().addr();
            let head = &frame[item.offset..item.offset + item.len - body.len()];
            let mut out = Vec::with_capacity(head.len() + body.len() - data.len() + json.len());
            out.extend_from_slice(head);
            out.extend_from_slice(&body[..start]);
            out.extend_from_slice(json.as_bytes());
            out.extend_from_slice(&body[start + data.len()..]);
            Some((item.offset, Some(out)))
         })
         .collect::<Vec<_>>();
      if edits.is_empty() {
         return Action::Pass;
      }
      Action::Replace(edit_frames(frame, &edits))
   }
}
