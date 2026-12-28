//! Room for the message box beside the buttons plugins add to its row.
//!
//! Every button takes its width from the text, on every line of it. So the
//! buttons get a line of their own, under or above the box as the user picked
//! in [`ComposerButtons`], or above it only once the text no longer fits on the
//! line it shares with them.

use phoenix_runtime::ComposerButtons;
use phoenix_ui_mobile::{
   Op,
   Prop,
   get_prop,
   prop,
};
use phoenix_wire::Value;

use crate::patches::{
   Patches,
   SlotKind,
   targets::Target,
   worker::{
      Job,
      queue,
   },
};

/// The view whose layout tells how wide the message box's bar is.
const CONTAINER: &str = "chat-input-container";
/// The bar's width until its layout tells, that of a small phone.
const NARROW: f32 = 320.0;
/// What the bar spends beside the row: 17 outside its frame and 10 inside it
/// on both sides, and send with its gap.
const AROUND: f32 = 17.0 + 10.0 + 10.0 + 17.0 + 36.0 + 8.0;
/// The gap in the row, and the attach button with its padding.
const GAP: f32 = 8.0;
const ATTACH: f32 = 34.0;
/// A button after the box, and the gap between two.
const BUTTON: f32 = 32.0;
const BUTTON_GAP: f32 = 10.0;
/// The height of the buttons' line.
const LINE: f32 = 38.0;
/// The box's own padding, both sides, less what it reaches under the attach
/// button.
const PADDING: f32 = 8.0 - 5.0;
/// How far the row of the box and the buttons reaches over Send, with its gap,
/// while Send is on the text's line alone.
const SEND: f32 = 36.0 + 8.0;
/// The margin Discord gives the view that holds the box, for where the mirror
/// keeps no props.
const DISCORDS: [f32; 4] = [-5.0, 0.0, 0.0, 0.0];
/// Where Discord aligns the row's views, likewise.
const DISCORDS_ALIGN: &str = "end";
/// The first character of CJK, emojis and the like, as wide as they are high.
const WIDE: char = '\u{1100}';

/// Where the message box, the buttons beside it and Send are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Apart {
   /// The row of the box and the buttons.
   row:      i32,
   /// The view that holds the box in the row.
   holder:   i32,
   /// The view beside the row that holds Send, or the microphone.
   send:     Option<i32>,
   /// The holder's margin while the buttons have a line of their own.
   margin:   Option<[f32; 4]>,
   /// Whether the buttons are at the top of the row.
   above:    bool,
   /// Whether they are there because the text no longer fit beside them.
   ran_out:  bool,
}

/// One thing [`Apart`] sets on a view.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Style {
   /// The row's views are aligned at its top.
   Top,
   Margin([f32; 4]),
}

impl Apart {
   fn styles(self) -> Vec<(i32, Style)> {
      let mut styles = Vec::new();
      if self.above {
         styles.push((self.row, Style::Top));
      }
      let Some(margin) = self.margin else {
         return styles;
      };
      styles.push((self.holder, Style::Margin(margin)));
      if let Some(send) = self.send {
         styles.push((self.row, Style::Margin([0.0, 0.0, -SEND, 0.0])));
         if !self.above {
            styles.push((send, Style::Margin([0.0, 0.0, 0.0, LINE])));
         }
      }
      styles
   }
}

/// About how wide `char` is at the box's font size.
const fn char_width(char: char) -> f32 {
   match char {
      'i' | 'j' | 'l' | 'I' | '.' | ',' | ':' | ';' | '\'' | '!' | '|' => 4.0,
      ' ' => 4.5,
      'f' | 'r' | 't' | '(' | ')' | '[' | ']' | '/' | '-' | '"' => 6.0,
      'm' | 'w' | 'M' | 'W' | '@' | '%' => 14.0,
      WIDE.. => 18.0,
      'A'..='Z' => 11.0,
      _ => 9.0,
   }
}

fn text_width(text: &str) -> f32 {
   text.chars().map(char_width).sum()
}

/// Whether `text` needs more than the `room` beside the buttons. Buttons that
/// are `apart` from it stay so until the text fits well, so a letter typed and
/// deleted does not move them back and forth.
fn needs_room(text: &str, room: f32, apart: bool) -> bool {
   if text.is_empty() {
      return false;
   }
   let least = if apart { room * 0.75 } else { room };
   text.contains('\n') || text_width(text) > least
}

fn margin_op(id: i32, margin: [f32; 4]) -> Op {
   Op::Update {
      id,
      props: vec![(Prop::MARGIN, Value::Rect(margin))],
   }
}

fn align_op(id: i32, align: &str) -> Op {
   Op::Update {
      id,
      props: vec![(prop!("align"), Value::Str(align.to_owned()))],
   }
}

/// What the user picked: where the buttons stand, and whether they go above a
/// long text that does not fit beside them.
fn picked() -> (ComposerButtons, bool) {
   (
      phoenix_runtime::composer_buttons(),
      phoenix_runtime::expand_composer_enabled(),
   )
}

impl Patches {
   /// Notes how wide the message box's bar is, from its layout event.
   pub fn composer_laid_out(&mut self, node: i32, payload: &Value) {
      if self.mirror.accessibility_id(node) != Some(CONTAINER) {
         return;
      }
      let width = match payload.field(prop!("width").key()) {
         #[expect(clippy::cast_possible_truncation, reason = "a width in dp")]
         Some(Value::F64(width)) => *width as f32,
         _ => return,
      };
      let scale = crate::themes::font_scale();
      if width > 0.0 && (self.composer_width, self.font_scale) != (Some(width), scale) {
         self.composer_width = Some(width);
         self.font_scale = scale;
         queue(Job::ArrangeComposer);
      }
   }

   /// Queues [`Self::arrange_composer`] when what is typed calls for it.
   pub fn composer_typed(&self) {
      if self.composer_stale || self.apart_for(picked()) != self.composer {
         queue(Job::ArrangeComposer);
      }
   }

   /// Where the message box goes for what is typed, or `None` for where
   /// Discord has it.
   fn apart_for(&self, (place, expand): (ComposerButtons, bool)) -> Option<Apart> {
      let beside = place == ComposerButtons::Beside;
      let (input, text) = self.mirror.composer()?;
      // Hiding Discord's only button there hides the view it shares with the
      // plugins' ones, which leaves no button beside the box. Two chats open at
      // once have a box and buttons each.
      let (slot, row, holder) = self
         .slots
         .iter()
         .filter(|slot| {
            slot.kind == SlotKind::Target(Target::Composer)
               && !slot.roots.is_empty()
               && !self.hidden_nodes.contains(&slot.parent)
         })
         .find_map(|slot| {
            let row = self.mirror.parent(slot.parent)?;
            Some((slot, row, self.child_with(row, input)?))
         })?;
      let shown = self
         .mirror
         .kids(slot.parent)
         .iter()
         .chain(&slot.roots)
         .filter(|id| !self.hidden_nodes.contains(id))
         .count();
      let count = f32::from(u8::try_from(shown).ok()?);
      let buttons = count.mul_add(BUTTON + BUTTON_GAP, -BUTTON_GAP);
      let row_width = self.composer_width.unwrap_or(NARROW) - AROUND;
      let room = row_width - ATTACH - GAP - GAP - buttons - PADDING;
      let apart = self
         .composer
         .is_some_and(|apart| apart.holder == holder && apart.ran_out);
      // Room for a larger font is room for less text.
      let room = room / self.font_scale.unwrap_or(1.0);
      let above = place != ComposerButtons::Under;
      let mut next = Apart {
         row,
         holder,
         send: self.send_beside(row),
         margin: None,
         above,
         ran_out: false,
      };
      if beside && !expand {
         // Discord's own row, but the buttons stay at the text's first line.
         return Some(next);
      }
      if beside && !needs_room(text, room, apart) {
         return None;
      }
      let (over, under) = if above { (LINE, 0.0) } else { (0.0, LINE) };
      let reach = next.send.map_or(0.0, |_| SEND);
      next.margin = Some([-(ATTACH + GAP), over, reach - (buttons + GAP), under]);
      next.ran_out = beside;
      Some(next)
   }

   /// The view after `row`, which holds Send, unless a plugin hides it.
   fn send_beside(&self, row: i32) -> Option<i32> {
      let siblings = self.mirror.kids(self.mirror.parent(row)?);
      let at = siblings.iter().position(|id| *id == row)?;
      let send = *siblings.get(at + 1)?;
      (!self.hidden_nodes.contains(&send)).then_some(send)
   }

   /// The child of `row` that is `node` or has it somewhere inside.
   fn child_with(&self, row: i32, mut node: i32) -> Option<i32> {
      loop {
         let parent = self.mirror.parent(node)?;
         if parent == row {
            return Some(node);
         }
         node = parent;
      }
   }

   /// Notes when Discord's `ops` write over the box's place, for
   /// [`Self::arrange_composer`] to write it again.
   pub fn composer_overwritten(&mut self, ops: &[Op]) {
      let Some(apart) = self.composer else {
         return;
      };
      let styles = apart.styles();
      self.composer_stale |= ops.iter().any(|op| {
         match op {
            Op::Create { id, .. } => styles.iter().any(|(styled, _)| styled == id),
            Op::Update { id, props } => {
               styles.iter().any(|(styled, style)| {
                  let prop = match style {
                     Style::Top => prop!("align"),
                     Style::Margin(_) => Prop::MARGIN,
                  };
                  styled == id && get_prop(props, prop).is_some()
               })
            },
            _ => false,
         }
      });
   }

   /// Goes back to what was `placed` before an update the bridge did not take,
   /// so the next arrangement sends all of it again.
   pub const fn composer_unsent(&mut self, placed: Option<Apart>) {
      self.composer = placed;
      self.composer_stale = true;
   }

   /// Redraws `target`, whose buttons leave the message box more room or less.
   pub fn refreshed(&mut self, target: Target) -> Vec<Op> {
      let mut out = self.redraw(target);
      if target == Target::Composer {
         out.extend(self.arrange_composer());
      }
      out
   }

   /// Gives the message box and the buttons beside it a line each, or one line
   /// again.
   pub fn arrange_composer(&mut self) -> Vec<Op> {
      self.arrange_composer_for(picked())
   }

   fn arrange_composer_for(&mut self, picked: (ComposerButtons, bool)) -> Vec<Op> {
      let next = self.apart_for(picked);
      let stale = std::mem::take(&mut self.composer_stale);
      if next == self.composer && !stale {
         return Vec::new();
      }
      let before = self.composer.map_or_else(Vec::new, Apart::styles);
      let after = next.map_or_else(Vec::new, Apart::styles);
      let same = |(id, style): &(i32, Style), (other, with): &(i32, Style)| {
         id == other && std::mem::discriminant(style) == std::mem::discriminant(with)
      };
      let mut out = Vec::new();
      for styled in &before {
         if !after.iter().any(|other| same(styled, other)) && self.mirror.exists(styled.0) {
            out.push(self.discords(*styled));
         }
      }
      for styled in after {
         if stale || !before.contains(&styled) {
            out.push(match styled {
               (id, Style::Top) => align_op(id, "start"),
               (id, Style::Margin(margin)) => margin_op(id, margin),
            });
         }
      }
      self.composer = next;
      out
   }

   /// Puts what `style` says of `id` back to what Discord has.
   fn discords(&self, (id, style): (i32, Style)) -> Op {
      let props = self.mirror.props(id);
      match style {
         Style::Top => {
            let align = props
               .and_then(|props| get_prop(props, prop!("align")))
               .and_then(Value::as_str)
               .unwrap_or(DISCORDS_ALIGN);
            align_op(id, align)
         },
         Style::Margin(_) => {
            let margin = match props.and_then(|props| get_prop(props, Prop::MARGIN)) {
               Some(Value::Rect(margin)) => *margin,
               _ if self.composer.is_some_and(|apart| apart.holder == id) => DISCORDS,
               _ => [0.0; 4],
            };
            margin_op(id, margin)
         },
      }
   }
}

#[cfg(test)]
mod tests {
   use phoenix_ui_mobile::ViewKind;

   use super::*;
   use crate::patches::{
      Before,
      Place,
      Slot,
   };

   /// row 10 > [attach 11, holder 12 > input 13, buttons 14 > emoji 15], with
   /// a plugin's buttons at `roots`.
   fn typed(roots: Vec<i32>, text: &str) -> Patches {
      typed_on(375.0, true, roots, text)
   }

   /// [`typed`] on a bar `width` wide, the mirror keeping props if `capture`.
   fn typed_on(width: f32, capture: bool, roots: Vec<i32>, text: &str) -> Patches {
      let mut patches = Patches {
         composer_width: Some(width),
         ..Patches::default()
      };
      let create = |id, kind, props| Op::Create { id, kind, props };
      let kids = |id, ids: &[i32]| {
         Op::Children {
            id,
            ids: ids.to_vec(),
         }
      };
      let aid = |aid: &str| vec![(Prop::ACCESSIBILITY_ID, Value::Str(aid.to_owned()))];
      patches.mirror.apply(
         &[
            Op::Root { id: 10 },
            create(10, ViewKind::View, Vec::new()),
            create(11, ViewKind::View, Vec::new()),
            create(12, ViewKind::View, vec![(
               Prop::MARGIN,
               Value::Rect([-5.0, 0.0, 0.0, 0.0]),
            )]),
            create(13, ViewKind::Input, aid("composer")),
            create(14, ViewKind::View, Vec::new()),
            create(15, ViewKind::View, aid("composer.expressions")),
            kids(12, &[13]),
            kids(14, &[15]),
            kids(10, &[11, 12, 14]),
         ],
         capture,
      );
      patches.slots.push(Slot {
         kind: SlotKind::Target(Target::Composer),
         anchor: 15,
         parent: 14,
         before: Before::Node(15),
         place: Place::Screen,
         all: roots.clone(),
         roots,
      });
      patches.mirror.set_composer_text(13, text.to_owned());
      patches
   }

   /// The margin `ops` end with for the box, after the row's alignment if that
   /// changes.
   fn margin(ops: &[Op]) -> Option<[f32; 4]> {
      match ops {
         [.., Op::Update { id: 12, props }] => {
            match props.as_slice() {
               [(Prop::MARGIN, Value::Rect(margin))] => Some(*margin),
               _ => None,
            }
         },
         _ => None,
      }
   }

   #[test]
   fn the_buttons_go_above_a_long_text_and_back() {
      let mut patches = typed(vec![100, 101], "hi");
      assert!(patches.arrange_composer().is_empty(), "a short text stays");

      let long = "a text that needs more than one line";
      patches.mirror.set_composer_text(13, long.to_owned());
      // Emoji and two plugin buttons with their gaps, and the row's gap.
      assert_eq!(patches.arrange_composer(), [
         align_op(10, "start"),
         margin_op(12, [-42.0, 38.0, -124.0, 0.0])
      ]);
      assert!(
         patches.arrange_composer().is_empty(),
         "they are there already"
      );

      patches.mirror.set_composer_text(13, String::new());
      assert_eq!(
         patches.arrange_composer(),
         [align_op(10, "end"), margin_op(12, [-5.0, 0.0, 0.0, 0.0])],
         "Discord's own place"
      );
   }

   #[test]
   fn a_text_that_would_wrap_goes_under_the_buttons() {
      // 108 dp are left beside two buttons on a bar 375 dp wide.
      let mut patches = typed(vec![100, 101], "thirteen here");
      assert!(patches.arrange_composer().is_empty());
      patches.mirror.set_composer_text(13, "fourteen chars".to_owned());
      assert!(margin(&patches.arrange_composer()).is_some());
   }

   #[test]
   fn an_empty_box_is_discords_even_without_room() {
      // Nothing is left beside so many buttons on a small phone.
      let mut patches = typed_on(320.0, false, vec![100, 101, 102, 103], "");
      assert!(patches.arrange_composer().is_empty());
      patches.mirror.set_composer_text(13, "a".to_owned());
      assert!(margin(&patches.arrange_composer()).is_some());
      patches.mirror.set_composer_text(13, String::new());
      assert_eq!(
         margin(&patches.arrange_composer()),
         Some([-5.0, 0.0, 0.0, 0.0]),
         "Discord's own place without its props at hand"
      );
   }

   #[test]
   fn a_box_goes_back_once_its_last_plugin_button_is_gone() {
      let mut patches = typed(vec![100], "a text that needs more than one line");
      assert!(margin(&patches.arrange_composer()).is_some());
      patches.slots[0].roots.clear();
      assert_eq!(margin(&patches.arrange_composer()), Some([-5.0, 0.0, 0.0, 0.0]));
   }

   #[test]
   fn a_hidden_button_leaves_the_box_its_room_until_it_shows() {
      let mut patches = typed(vec![100], "a text that needs more than one line");
      patches.mirror.apply(
         &[
            Op::Create {
               id:    16,
               kind:  ViewKind::View,
               props: vec![(Prop::ACCESSIBILITY_ID, Value::Str("gift".to_owned()))],
            },
            Op::Children {
               id:  14,
               ids: vec![15, 16],
            },
         ],
         true,
      );
      let three = Some([-42.0, 38.0, -124.0, 0.0]);
      assert_eq!(margin(&patches.arrange_composer()), three);

      patches.hidden.insert("gift".to_owned(), 1);
      let ops = patches.refresh_hidden();
      assert!(matches!(ops[0], Op::Update { id: 16, .. }), "hidden first");
      assert_eq!(margin(&ops[1..]), Some([-42.0, 38.0, -82.0, 0.0]));
      assert!(patches.refresh_hidden().is_empty(), "it is settled");

      patches.hidden.clear();
      let ops = patches.refresh_hidden();
      assert!(matches!(ops[0], Op::Update { id: 16, .. }), "shown first");
      assert_eq!(margin(&ops[1..]), three);
   }

   #[test]
   fn a_box_goes_back_while_the_view_of_its_buttons_is_hidden() {
      let mut patches = typed(vec![100], "a text that needs more than one line");
      assert!(margin(&patches.arrange_composer()).is_some());

      // The emoji button is alone in its view, which hides in its place.
      patches.hidden.insert("composer.expressions".to_owned(), 1);
      let ops = patches.refresh_hidden();
      assert!(matches!(ops[0], Op::Update { id: 14, .. }));
      assert_eq!(margin(&ops[1..]), Some([-5.0, 0.0, 0.0, 0.0]));

      patches.hidden.clear();
      assert!(margin(&patches.refresh_hidden()[1..]).is_some());
   }

   #[test]
   fn a_line_break_goes_under_the_buttons() {
      let mut patches = typed(vec![100], "a\nb");
      assert!(margin(&patches.arrange_composer()).is_some());
   }

   #[test]
   fn a_box_without_plugin_buttons_stays_discords() {
      let mut patches = typed(Vec::new(), "a text that needs more than one line");
      assert!(patches.arrange_composer().is_empty());
   }

   #[test]
   fn a_letter_at_the_edge_does_not_move_the_box_back() {
      let mut patches = typed(vec![100, 101], "");
      let fits = (1..80)
         .take_while(|count| {
            patches.mirror.set_composer_text(13, "a".repeat(*count));
            patches.arrange_composer().is_empty()
         })
         .count();
      patches.mirror.set_composer_text(13, "a".repeat(fits));
      assert!(patches.arrange_composer().is_empty(), "apart a letter ago");
   }

   #[test]
   fn a_text_stays_beside_the_buttons_as_long_as_it_fits_in_little_room() {
      // Five buttons on a bar 380 dp wide leave 29 dp, for three letters.
      let expanding = (ComposerButtons::Beside, true);
      let mut patches = typed_on(380.0, true, vec![100, 101, 102, 103], "");
      for text in ["", "T", "Th", "The"] {
         patches.mirror.set_composer_text(13, text.to_owned());
         assert_eq!(patches.arrange_composer_for(expanding), Vec::new());
      }
      patches.mirror.set_composer_text(13, "Then".to_owned());
      assert!(margin(&patches.arrange_composer_for(expanding)).is_some());
      patches.mirror.set_composer_text(13, "The".to_owned());
      assert_eq!(patches.arrange_composer_for(expanding), Vec::new());
      patches.mirror.set_composer_text(13, "Th".to_owned());
      assert_eq!(
         margin(&patches.arrange_composer_for(expanding)),
         Some([-5.0, 0.0, 0.0, 0.0])
      );
   }

   #[test]
   fn an_arrangement_that_was_not_sent_is_sent_again() {
      let mut patches = typed_with_send("");
      let under = (ComposerButtons::Under, true);
      let first = patches.arrange_composer_for(under);
      patches.composer_unsent(None);
      assert_eq!(patches.arrange_composer_for(under), first);

      let placed = patches.composer;
      let beside = (ComposerButtons::Beside, true);
      let back = patches.arrange_composer_for(beside);
      assert_eq!(back.len(), 3);
      patches.composer_unsent(placed);
      assert_eq!(patches.arrange_composer_for(beside), back);
   }

   #[test]
   fn a_larger_font_leaves_room_for_less_text() {
      let expanding = (ComposerButtons::Beside, true);
      let mut patches = typed_on(380.0, true, vec![100, 101, 102, 103], "The");
      patches.font_scale = Some(1.3);
      assert!(margin(&patches.arrange_composer_for(expanding)).is_some());
   }

   /// [`typed`] in Discord's outer row, with Send 31 after the box's row.
   fn typed_with_send(text: &str) -> Patches {
      let mut patches = typed(vec![100, 101], text);
      let create = |id| {
         Op::Create {
            id,
            kind: ViewKind::View,
            props: Vec::new(),
         }
      };
      patches.mirror.apply(
         &[create(30), create(31), Op::Children {
            id:  30,
            ids: vec![10, 31],
         }],
         true,
      );
      patches
   }

   #[test]
   fn the_line_of_buttons_reaches_over_send_which_stays_with_the_text() {
      let mut patches = typed_with_send("");
      let row = margin_op(10, [0.0, 0.0, -44.0, 0.0]);
      assert_eq!(
         patches.arrange_composer_for((ComposerButtons::Above, true)),
         [
            align_op(10, "start"),
            margin_op(12, [-42.0, 38.0, -80.0, 0.0]),
            row,
         ]
      );
      assert_eq!(
         patches.arrange_composer_for((ComposerButtons::Under, true)),
         [
            align_op(10, "end"),
            margin_op(12, [-42.0, 0.0, -80.0, 38.0]),
            margin_op(31, [0.0, 0.0, 0.0, 38.0]),
         ],
         "Send goes up to the text"
      );
      assert_eq!(
         patches.arrange_composer_for((ComposerButtons::Beside, true)),
         [
            margin_op(12, [-5.0, 0.0, 0.0, 0.0]),
            margin_op(10, [0.0; 4]),
            margin_op(31, [0.0; 4]),
         ]
      );
   }

   #[test]
   fn the_buttons_stay_at_the_first_line_of_a_text_that_does_not_expand() {
      let mut patches = typed_with_send("a text that needs more than one line");
      let off = (ComposerButtons::Beside, false);
      assert_eq!(patches.arrange_composer_for(off), [align_op(10, "start")]);
      patches.mirror.set_composer_text(13, String::new());
      assert_eq!(patches.arrange_composer_for(off), Vec::new());
   }

   #[test]
   fn turning_the_switch_off_restores_discords_place() {
      let mut patches = typed(vec![100, 101], "a text that needs more than one line");
      let [on, off] = [true, false].map(|on| (ComposerButtons::Beside, on));
      assert!(margin(&patches.arrange_composer_for(on)).is_some());
      assert_eq!(
         margin(&patches.arrange_composer_for(off)),
         Some([-5.0, 0.0, 0.0, 0.0])
      );
      assert_eq!(patches.arrange_composer_for(off), Vec::new());
      assert!(margin(&patches.arrange_composer_for(on)).is_some());
   }

   #[test]
   fn typing_moves_nothing_while_the_buttons_have_a_line_of_their_own() {
      for place in [ComposerButtons::Under, ComposerButtons::Above] {
         for expand in [true, false] {
            let mut patches = typed(vec![100, 101], "");
            assert!(!patches.arrange_composer_for((place, expand)).is_empty());
            for text in ["a", "a text that needs more than one line", "a\nb", ""] {
               patches.mirror.set_composer_text(13, text.to_owned());
               assert_eq!(patches.arrange_composer_for((place, expand)), Vec::new());
            }

            patches.slots[0].roots.clear();
            assert!(!patches.arrange_composer_for((place, expand)).is_empty());
            assert_eq!(patches.composer, None, "the last plugin button is gone");
         }
      }
   }

   #[test]
   fn a_text_that_fits_goes_back_beside_the_buttons_from_a_line_of_its_own() {
      let mut patches = typed(vec![100], "");
      let expanding = (ComposerButtons::Beside, true);
      let fits = (1..80)
         .take_while(|count| {
            patches.mirror.set_composer_text(13, "a".repeat(*count));
            patches.apart_for(expanding).is_none()
         })
         .count();
      patches.mirror.set_composer_text(13, "a".repeat(fits));
      for place in [ComposerButtons::Under, ComposerButtons::Above] {
         assert!(!patches.arrange_composer_for((place, true)).is_empty());
         assert_eq!(
            margin(&patches.arrange_composer_for(expanding)),
            Some([-5.0, 0.0, 0.0, 0.0])
         );
      }
   }

   #[test]
   fn what_discord_writes_over_the_boxs_place_is_written_again() {
      let mut patches = typed(vec![100, 101], "");
      let above = (ComposerButtons::Above, true);
      let placed = patches.arrange_composer_for(above);
      assert_eq!(placed.len(), 2);

      let view = |id| {
         Op::Create {
            id,
            kind: ViewKind::View,
            props: Vec::new(),
         }
      };
      for theirs in [
         align_op(10, "end"),
         margin_op(12, [-5.0, 0.0, 0.0, 0.0]),
         view(10),
         view(12),
      ] {
         patches.composer_overwritten(&[theirs]);
         assert_eq!(patches.arrange_composer_for(above), placed);
         assert_eq!(patches.arrange_composer_for(above), Vec::new());
      }

      patches.composer_overwritten(&[align_op(12, "end"), margin_op(10, [0.0; 4]), view(11)]);
      assert_eq!(patches.arrange_composer_for(above), Vec::new());
   }

   #[test]
   fn a_chat_over_another_has_its_own_box_placed() {
      let mut patches = typed(vec![100, 101], "");
      let under = (ComposerButtons::Under, false);
      assert!(margin(&patches.arrange_composer_for(under)).is_some());

      let create = |id, kind, aid: &str| {
         Op::Create {
            id,
            kind,
            props: vec![(Prop::ACCESSIBILITY_ID, Value::Str(aid.to_owned()))],
         }
      };
      let kids = |id, ids: &[i32]| {
         Op::Children {
            id,
            ids: ids.to_vec(),
         }
      };
      patches.mirror.apply(
         &[
            create(20, ViewKind::View, "row"),
            create(22, ViewKind::View, "holder"),
            create(23, ViewKind::Input, "composer"),
            create(24, ViewKind::View, "buttons"),
            create(25, ViewKind::View, "composer.expressions"),
            kids(22, &[23]),
            kids(24, &[25]),
            kids(20, &[22, 24]),
         ],
         true,
      );
      patches.slots.push(Slot {
         kind:   SlotKind::Target(Target::Composer),
         anchor: 25,
         parent: 24,
         before: Before::Node(25),
         place:  Place::Screen,
         all:    vec![200, 201],
         roots:  vec![200, 201],
      });
      assert_eq!(patches.arrange_composer_for(under), [
         margin_op(12, [-5.0, 0.0, 0.0, 0.0]),
         margin_op(22, [-42.0, 0.0, -124.0, 38.0]),
      ]);
   }

   #[test]
   fn the_buttons_go_from_one_side_of_the_box_to_the_other() {
      let mut patches = typed(vec![100, 101], "");
      let under = margin_op(12, [-42.0, 0.0, -124.0, 38.0]);
      let above = margin_op(12, [-42.0, 38.0, -124.0, 0.0]);
      let mut arrange = |place| patches.arrange_composer_for((place, true));
      assert_eq!(arrange(ComposerButtons::Under), [under.clone()]);
      assert_eq!(arrange(ComposerButtons::Above), [
         align_op(10, "start"),
         above
      ]);
      assert_eq!(arrange(ComposerButtons::Under), [
         align_op(10, "end"),
         under
      ]);
   }
}
