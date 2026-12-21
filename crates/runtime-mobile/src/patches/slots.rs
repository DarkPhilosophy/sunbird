//! Slots: plugin nodes kept under Phoenix's parents, drawn and redrawn.

use std::collections::HashSet;

use phoenix_ui_mobile::{
   Op,
   Prop,
   ViewKind,
   prop,
};
use phoenix_wire::Value;

use crate::patches::{
   Before,
   ContributionId,
   Draft,
   Handler,
   Outcome,
   Patches,
   Place,
   RESULTS_CAP,
   Slot,
   SlotKind,
   targets::Target,
   worker::{
      Job,
      queue,
   },
};

/// How often a decoration is asked again while its plugin is busy. Each ask
/// waits up to 20 ms for the plugin, so this outlasts the 250 ms plugins were
/// seen busy with READY on a phone, while the worker's other jobs go between.
const BUSY_TRIES: u8 = 16;

impl Patches {
   /// Forgets the slots and anchors under or at `deleted` nodes. Returns the
   /// plugin nodes that go with them and the parents still on screen that
   /// held them.
   pub fn drop_deleted(&mut self, deleted: &[i32]) -> (Vec<i32>, HashSet<i32>) {
      let gone = deleted.iter().copied().collect::<HashSet<_>>();
      let (mut orphans, parents) =
         self.retire(|slot| gone.contains(&slot.parent) || gone.contains(&slot.anchor));
      for id in deleted {
         self.grown.remove(id);
         for anchors in self.anchors.values_mut() {
            anchors.remove(id);
         }
         self.shown.remove(id);
         self.static_tabs.remove(id);
         self.rust_heights.remove(id);
         self.page_heights.retain(|(pager, _), _| pager != id);
         self.tab_parts.remove(id);
         self.patched_lists.remove(id);
         self.hidden_nodes.remove(id);
         if self.suggestions.scroll == Some(*id) {
            orphans.extend(self.drop_suggestions());
         }
      }
      (orphans, parents)
   }

   /// Forgets the target slots at `anchors`, rows Phoenix gave another
   /// accessibility id, and their anchors, like [`Self::drop_deleted`].
   pub fn drop_anchors(&mut self, anchors: &[i32]) -> (Vec<i32>, HashSet<i32>) {
      let dropped = self
         .retire(|slot| matches!(slot.kind, SlotKind::Target(_)) && anchors.contains(&slot.anchor));
      for id in anchors {
         for set in self.anchors.values_mut() {
            set.remove(id);
         }
      }
      dropped
   }

   /// Forgets the slots `gone` picks, returning their plugin nodes and the
   /// parents still on screen that held them.
   pub fn retire(&mut self, gone: impl Fn(&Slot) -> bool) -> (Vec<i32>, HashSet<i32>) {
      let (gone, kept) = std::mem::take(&mut self.slots)
         .into_iter()
         .partition::<Vec<_>, _>(|slot| gone(slot));
      self.slots = kept;
      let mut orphans = Vec::new();
      let mut parents = HashSet::new();
      for slot in gone {
         match slot.kind {
            SlotKind::Menu(menu) => {
               if let Some(answer) = self.menus.remove(&menu) {
                  answer.send(-1);
               }
            },
            SlotKind::Page(page) => {
               self.trees.remove(&page);
               queue(Job::ClosePage(page));
            },
            SlotKind::Mounted(mount) => {
               self.mounted.remove(&mount);
            },
            SlotKind::Target(_) | SlotKind::Suggestions | SlotKind::Banner(_) => {},
         }
         self.grown.remove(&slot.parent);
         if self.mirror.exists(slot.parent) {
            parents.insert(slot.parent);
         }
         self.forget_slot(&slot);
         orphans.extend(slot.all);
      }
      (orphans, parents)
   }

   /// Opens `target`'s slot for the anchor `id` and draws into it. Returns
   /// the parent when it opened a new slot.
   pub fn place(&mut self, target: Target, id: i32, out: &mut Vec<Op>) -> Option<i32> {
      if !self
         .contributions
         .iter()
         .any(|contribution| contribution.target == target.drawn_by())
      {
         return None;
      }
      let aid = self
         .mirror
         .accessibility_id(id)
         .unwrap_or_default()
         .to_owned();
      if !target.matches(&aid) {
         return None;
      }
      let placement = target.place(&self.mirror, id, &aid, &self.seen)?;
      let before = match target {
         Target::ActionTop => Before::Start,
         _ => placement.before.map_or(Before::End, Before::Node),
      };
      if let Some(slot) = self
         .slots
         .iter_mut()
         .find(|slot| slot.parent == placement.parent && slot.kind == SlotKind::Target(target))
      {
         slot.before = before;
         return None;
      }
      if target == Target::Member
         && let Some(name) = Target::stretched_name(&self.mirror, id, &aid)
      {
         // The name stops growing and the slot grows in its place, so the
         // decorations follow the name and the time stays at the end.
         self.grown.insert(placement.parent);
         self.late.push(Op::Update {
            id:    name,
            props: vec![
               (prop!("flex"), Value::F64(0.0)),
               (prop!("shrink"), Value::Bool(true)),
            ],
         });
      }
      if target.reopens() {
         self.ask_again(target, &placement.place);
      }
      if target == Target::ActionTop
         && let Some(first) = placement.before
      {
         // Discord's first row is rounded like the group, which clips it.
         self.late.push(Op::Update {
            id:    first,
            props: vec![
               (Prop::RADIUS, Value::F64(0.0)),
               (Prop::RADIUS_TOP_LEFT, Value::F64(0.0)),
               (Prop::RADIUS_TOP_RIGHT, Value::F64(0.0)),
            ],
         });
      }
      if target.menu() {
         let rows = self
            .contributions
            .iter()
            .filter(|contribution| contribution.target == target)
            .map(|contribution| contribution.id)
            .collect::<Vec<_>>();
         self.results.retain(|(row, _), _| !rows.contains(row));
      }
      self.slots.push(Slot {
         kind: SlotKind::Target(target),
         anchor: id,
         parent: placement.parent,
         before,
         place: placement.place,
         roots: Vec::new(),
         all: Vec::new(),
      });
      let index = self.slots.len() - 1;
      self.fill(index, out);
      Some(placement.parent)
   }

   /// Asks the plugins again whether `target`'s conditional rows show at
   /// `place`. What they said last stays drawn until they answer.
   fn ask_again(&mut self, target: Target, place: &Place) {
      let known = self
         .contributions
         .iter()
         .filter(|contribution| contribution.target == target.drawn_by() && contribution.conditional)
         .map(|contribution| (contribution.id, place.clone()))
         .collect::<Vec<_>>();
      for key in known {
         if self.pending.insert(key.clone()) {
            queue(Job::Evaluate(key.0, key.1));
         } else {
            // The answer on its way is an earlier opening's, so this one is
            // asked when it comes.
            self.stale.insert(key);
         }
      }
   }

   /// Draws slot `index` anew into `out`. The caller deletes what it held.
   fn fill(&mut self, index: usize, out: &mut Vec<Op>) {
      let SlotKind::Target(target) = self.slots[index].kind else {
         return;
      };
      let place = self.slots[index].place.clone();
      let contributions = self
         .contributions
         .iter()
         .filter(|contribution| contribution.target == target.drawn_by())
         .collect::<Vec<_>>();
      for contribution in &contributions {
         let key = (contribution.id, place.clone());
         if (target.evaluates() || contribution.conditional)
            && !self.results.contains_key(&key)
            && self.pending.insert(key)
         {
            queue(Job::Evaluate(contribution.id, place.clone()));
         }
      }
      let ids = contributions
         .iter()
         .map(|contribution| contribution.id)
         .collect::<Vec<_>>();
      let drafts = self
         .templates
         .draw(target, &contributions, &place, &|contribution| {
            self.results.get(&(contribution.id, place.clone())).cloned()
         });
      let row = |grows: bool| {
         let mut props = vec![
            (prop!("direction"), Value::Str("row".to_owned())),
            (prop!("gap"), Value::F64(4.0)),
            (prop!("align"), Value::Str("center".to_owned())),
         ];
         if grows {
            props.extend([
               (prop!("flex"), Value::F64(1.0)),
               (prop!("minWidth"), Value::F64(0.0)),
               (Prop::PADDING, Value::Rect([4.0, 0.0, 0.0, 0.0])),
            ]);
         }
         props
      };
      // A profile's name may sit in a column, which stays as Phoenix laid it
      // out, so its decorations line up in a row of their own.
      let wrap = if self.grown.contains(&self.slots[index].parent) {
         Some(row(true))
      } else {
         (target == Target::ProfileName && !drafts.is_empty()).then(|| row(false))
      };
      let drafts = match wrap {
         Some(props) => {
            vec![Draft {
               kind: ViewKind::View,
               props,
               kids: drafts,
               press: None,
               src: None,
            }]
         },
         None => drafts,
      };
      let mut roots = Vec::new();
      let mut all = Vec::new();
      for mut draft in drafts {
         if target == Target::TabPage {
            self.restore_typed(&mut draft, &place);
         }
         let root = self.emit(draft, None, out, &mut all);
         if target == Target::Tab
            && let [.., text, _, bar, _] = all[..]
         {
            // Kids come first: text, inner, bar, then the tab.
            self.tab_parts.insert(root, (text, bar));
         }
         roots.push(root);
      }
      self.slots[index].roots = roots;
      self.slots[index].all = all;
      if target == Target::Tab {
         out.extend(self.tab_looks(self.slots[index].anchor));
      }
      // The content's tint, once no answer for it is outstanding.
      if target == Target::Content
         && !ids
            .iter()
            .any(|id| self.pending.contains(&(*id, place.clone())))
      {
         let tint = ids.iter().find_map(|id| {
            match self.results.get(&(*id, place.clone())) {
               Some(Outcome::Text(Some(rendered))) => rendered.tint,
               _ => None,
            }
         });
         if let Place::Message(message) = place {
            self.set_tint(&message, tint, out);
         }
      }
   }

   pub fn emit(
      &mut self,
      draft: Draft,
      inherited: Option<&Handler>,
      out: &mut Vec<Op>,
      all: &mut Vec<i32>,
   ) -> i32 {
      self.emit_seen(draft, inherited, out, all, &mut Vec::new())
   }

   /// [`Self::emit`], noting the id each template node (by `src`) got.
   pub fn emit_seen(
      &mut self,
      draft: Draft,
      inherited: Option<&Handler>,
      out: &mut Vec<Op>,
      all: &mut Vec<i32>,
      seen: &mut Vec<(u32, i32)>,
   ) -> i32 {
      let handler = draft.press.or_else(|| inherited.cloned());
      let ids = draft
         .kids
         .into_iter()
         .map(|kid| self.emit_seen(kid, handler.as_ref(), out, all, seen))
         .collect::<Vec<_>>();
      let id = self.next_id;
      self.next_id += 1;
      if let Some(src) = draft.src {
         seen.push((src, id));
      }
      if let Some(handler) = handler {
         self.handlers.insert(id, handler);
      }
      out.push(Op::Create {
         id,
         kind: draft.kind,
         props: draft.props,
      });
      if !ids.is_empty() {
         out.push(Op::Children { id, ids });
      }
      all.push(id);
      id
   }

   /// `parent`'s children as Rust has them, with the slots spliced in.
   pub fn merged(&self, parent: i32) -> Vec<i32> {
      let mut list = self.mirror.kids(parent).to_vec();
      for slot in self.slots.iter().filter(|slot| slot.parent == parent) {
         let at = match slot.before {
            Before::Start => 0,
            Before::Node(node) => list.iter().position(|id| *id == node).unwrap_or(list.len()),
            Before::End => list.len(),
         };
         list.splice(at..at, slot.roots.iter().copied());
      }
      list
   }

   pub fn forget_slot(&mut self, slot: &Slot) {
      self.forget_ids(&slot.all);
   }

   pub fn forget_ids(&mut self, ids: &[i32]) {
      for id in ids {
         self.handlers.remove(id);
         self.tab_parts.remove(id);
      }
   }

   pub fn redraw(&mut self, target: Target) -> Vec<Op> {
      Target::ALL
         .into_iter()
         .filter(|drawn| drawn.drawn_by() == target)
         .flat_map(|drawn| self.refresh(drawn))
         .collect()
   }

   /// Draws every slot of `target` anew, and opens slots at anchors that had
   /// none.
   pub fn refresh(&mut self, target: Target) -> Vec<Op> {
      let mut out = Vec::new();
      let mut deletes = Vec::new();
      let mut touched = HashSet::new();
      for index in 0..self.slots.len() {
         if self.slots[index].kind != SlotKind::Target(target) {
            continue;
         }
         let old = std::mem::take(&mut self.slots[index].all);
         self.forget_ids(&old);
         deletes.extend(old);
         self.fill(index, &mut out);
         touched.insert(self.slots[index].parent);
      }
      let anchors = self
         .anchors
         .get(&target)
         .map_or_else(Vec::new, |anchors| anchors.iter().copied().collect());
      for anchor in anchors {
         if let Some(parent) = self.place(target, anchor, &mut out) {
            touched.insert(parent);
         }
      }
      let mut ops = self.finish(out, touched, deletes);
      ops.append(&mut self.late);
      ops
   }

   /// Records a plugin's answer and redraws the slots it was for.
   pub fn evaluated(
      &mut self,
      contribution: ContributionId,
      place: Place,
      outcome: Outcome,
   ) -> Vec<Op> {
      let key = (contribution, place);
      let outcome = match outcome {
         Outcome::Busy => {
            let tries = self.busy.entry(key.clone()).or_default();
            *tries += 1;
            if *tries < BUSY_TRIES {
               queue(Job::Evaluate(key.0, key.1));
               return Vec::new();
            }
            // What it said last stands, and the next opening asks again.
            self
               .results
               .get(&key)
               .cloned()
               .unwrap_or(Outcome::Text(None))
         },
         outcome => outcome,
      };
      self.busy.remove(&key);
      self.pending.remove(&key);
      let again = self.stale.remove(&key);
      let Some(target) = self
         .contributions
         .iter()
         .find(|known| known.id == contribution)
         .map(|known| known.target)
      else {
         // Its plugin left while the answer was on its way, so nothing is asked again.
         return Vec::new();
      };
      if again && self.pending.insert(key.clone()) {
         queue(Job::Evaluate(key.0, key.1.clone()));
      }
      if self.results.len() >= RESULTS_CAP {
         self.results.clear();
      }
      let shows =
         |outcome: &Outcome| !matches!(outcome, Outcome::Text(None) | Outcome::Shown(false));
      let visible = shows(&outcome);
      // A row that shows as it did stays as it is drawn.
      let same = matches!(
         (self.results.get(&key), &outcome),
         (Some(Outcome::Shown(was)), Outcome::Shown(now)) if was == now
      );
      let place = key.1.clone();
      let was = self.results.insert(key, outcome);
      // The content's tint waits for the last answer about the message, so
      // that answer draws it even when its own row stays hidden: the tint an
      // answer gives, or the end of one no answer gives any more.
      let tinted = matches!(&place, Place::Message(message) if self.tints.contains_key(message));
      let tints = target == Target::Content
         && !self.contributions.iter().any(|known| {
            known.target == target && self.pending.contains(&(known.id, place.clone()))
         })
         && (tinted
            || self.contributions.iter().any(|known| {
               known.target == target
                  && matches!(
                     self.results.get(&(known.id, place.clone())),
                     Some(Outcome::Text(Some(rendered))) if rendered.tint.is_some()
                  )
            }));
      if !tints && (same || (!visible && !was.as_ref().is_some_and(shows))) {
         return Vec::new();
      }
      let mut out = Vec::new();
      let mut deletes = Vec::new();
      let mut touched = HashSet::new();
      for index in 0..self.slots.len() {
         let slot = &self.slots[index];
         if !matches!(slot.kind, SlotKind::Target(drawn) if drawn.drawn_by() == target)
            || slot.place != place
         {
            continue;
         }
         let old = std::mem::take(&mut self.slots[index].all);
         self.forget_ids(&old);
         deletes.extend(old);
         self.fill(index, &mut out);
         touched.insert(self.slots[index].parent);
      }
      self.finish(out, touched, deletes)
   }

   fn finish(&self, mut out: Vec<Op>, touched: HashSet<i32>, deletes: Vec<i32>) -> Vec<Op> {
      for parent in touched {
         if self.mirror.has_kids(parent) {
            out.push(Op::Children {
               id:  parent,
               ids: self.merged(parent),
            });
         }
      }
      if !deletes.is_empty() {
         out.push(Op::Delete { ids: deletes });
      }
      out
   }
}

#[cfg(test)]
mod tests {
   use super::*;
   use crate::patches::{
      Contribution,
      worker::queued,
   };

   /// How often `id` was asked about `place` since the last look.
   fn asked(id: ContributionId, place: &Place) -> usize {
      queued()
         .iter()
         .filter(|job| matches!(job, Job::Evaluate(asked, at) if *asked == id && at == place))
         .count()
   }

   #[test]
   fn an_opening_asks_again_once_an_earlier_answer_comes() {
      let id = ContributionId::next();
      let mut patches = Patches::default();
      patches.contributions.push(Contribution {
         id,
         plugin: "plugin".to_owned(),
         target: Target::Action,
         label: "Row".to_owned(),
         icon: None,
         tint: None,
         danger: false,
         priority: 0,
         conditional: true,
      });
      let place = Place::Message("1".to_owned());
      let key = (id, place.clone());
      patches.results.insert(key.clone(), Outcome::Shown(true));

      // The sheet opens, closes and opens again before the plugin answers.
      patches.ask_again(Target::Action, &place);
      assert_eq!(asked(id, &place), 1, "the first opening is asked");
      patches.ask_again(Target::Action, &place);
      assert_eq!(asked(id, &place), 0, "an answer is on its way");
      patches.evaluated(id, place.clone(), Outcome::Shown(false));
      assert!(patches.pending.contains(&key), "the second opening is asked");
      assert_eq!(asked(id, &place), 1, "the second opening is asked");

      patches.evaluated(id, place.clone(), Outcome::Shown(true));
      assert_eq!(asked(id, &place), 0);
      assert!(!patches.pending.contains(&key));
      assert!(matches!(patches.results.get(&key), Some(Outcome::Shown(true))));
   }

   #[test]
   fn an_opening_before_the_first_answer_asks_again() {
      let id = ContributionId::next();
      let mut patches = Patches::default();
      patches.contributions.push(Contribution {
         id,
         plugin: "plugin".to_owned(),
         target: Target::Action,
         label: "Row".to_owned(),
         icon: None,
         tint: None,
         danger: false,
         priority: 0,
         conditional: true,
      });
      let place = Place::Message("1".to_owned());
      let key = (id, place.clone());

      // The sheet opens again before the plugin said anything about the row.
      patches.ask_again(Target::Action, &place);
      assert!(patches.pending.contains(&key), "the first opening is asked");
      assert_eq!(asked(id, &place), 1, "the first opening is asked");
      patches.ask_again(Target::Action, &place);
      assert_eq!(asked(id, &place), 0, "an answer is on its way");
      patches.evaluated(id, place.clone(), Outcome::Shown(false));
      assert!(patches.pending.contains(&key), "the second opening is asked");
      assert_eq!(asked(id, &place), 1, "the second opening is asked");

      patches.evaluated(id, place.clone(), Outcome::Shown(true));
      assert_eq!(asked(id, &place), 0);
      assert!(!patches.pending.contains(&key));
   }

   #[test]
   fn an_answer_for_a_row_that_left_asks_nothing() {
      let id = ContributionId::next();
      let mut patches = Patches::default();
      patches.contributions.push(Contribution {
         id,
         plugin: "plugin".to_owned(),
         target: Target::Action,
         label: "Row".to_owned(),
         icon: None,
         tint: None,
         danger: false,
         priority: 0,
         conditional: true,
      });
      let place = Place::Message("1".to_owned());
      let key = (id, place.clone());

      // The sheet opens twice, then the plugin unloads before it answers.
      patches.ask_again(Target::Action, &place);
      patches.ask_again(Target::Action, &place);
      assert_eq!(asked(id, &place), 1, "only the first opening is asked");
      assert!(patches.stale.contains(&key));
      patches.contributions.clear();

      patches.evaluated(id, place.clone(), Outcome::Shown(true));
      assert_eq!(asked(id, &place), 0, "no one is left to ask");
      assert!(!patches.pending.contains(&key));
      assert!(!patches.stale.contains(&key));
   }
}
