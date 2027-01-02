//! Both names and both equality classes of ticket generation. Only equality
//! is observable, so canonicalize the current generation after each edge.
use super::*;
use std::collections::{HashMap, VecDeque};

fn inputs(state: &Editor, names: &[ConfigName; 2]) -> Vec<Input> {
    let mut events = vec![
        Input::Edit,
        Input::Save,
        Input::SaveAndSwitch,
        Input::Cancel,
        Input::Discard,
        Input::Deleted,
        Input::Changed,
    ];
    for name in names {
        events.push(Input::Select(name.clone()));
        for generation in [state.generation, state.generation.wrapping_sub(1)] {
            let ticket = Ticket {
                name: name.clone(),
                generation,
            };
            for ok in [false, true] {
                events.push(Input::Loaded(ticket.clone(), ok));
                events.push(Input::Saved(ticket.clone(), ok));
            }
        }
    }
    events
}

fn check(before: &Editor, input: &Input, after: &Editor, effect: &Effect) {
    let accepted = matches!(input,Input::Saved(t,true) if before.matches(t)
        && before.flight == Some(Flight::Submitted));
    let discarded = matches!(input, Input::Discard)
        && !before.saving()
        && (before.switch.is_some() || matches!(before.load, Load::Stale | Load::Missing));
    if matches!(input, Input::Edit)
        && matches!(before.load, Load::Ready | Load::Missing | Load::Stale)
    {
        assert!(after.dirty);
        if before.saving() {
            assert_eq!(after.flight, Some(Flight::Edited));
        }
    }
    if accepted || discarded {
        assert!(!after.dirty && !after.saving());
        if let Some(name) = &before.switch {
            assert_eq!(after.target.as_ref(), Some(name));
            assert!(matches!(effect,Effect::Read(t) if &t.name == name));
        }
    }
    if before.dirty && !accepted && !discarded {
        assert!(after.dirty);
        assert_eq!(before.target, after.target);
        assert!(matches!(effect, Effect::Keep | Effect::Write(_)));
    }
    match effect {
        Effect::Write(t) => {
            assert_eq!(before.load, Load::Ready);
            assert!(matches!(input, Input::Save | Input::SaveAndSwitch));
            assert_eq!(
                before.switch.is_some(),
                matches!(input, Input::SaveAndSwitch)
            );
            assert!(!before.saving());
            assert_eq!(Some(&t.name), before.target.as_ref());
            assert!(after.matches(t) && !before.matches(t));
        }
        Effect::Read(t) => {
            assert!(after.matches(t) && !before.matches(t));
            assert_eq!(after.load, Load::Loading);
        }
        Effect::Bind => assert!(
            matches!(input,Input::Loaded(t,true) if before.matches(t) && before.load == Load::Loading)
        ),
        Effect::Accept => assert!(accepted),
        Effect::Keep | Effect::Reset => {}
    }
    if let Input::Select(name) = input
        && !before.saving()
        && !before.dirty
    {
        let should_read = before.target.as_ref() != Some(name) || before.load == Load::Failed;
        assert_eq!(
            matches!(effect, Effect::Read(t) if &t.name == name),
            should_read
        );
        if !should_read {
            assert_eq!(before, after);
            assert_eq!(*effect, Effect::Keep);
        }
    }
    if matches!(input, Input::Cancel) {
        assert_eq!(*effect, Effect::Keep);
        if before.saving() {
            assert_eq!(before, after);
        } else {
            let mut expected = before.clone();
            expected.switch = None;
            assert_eq!(after, &expected);
        }
    }
    if matches!(input, Input::Changed) {
        if before.saving() || before.target.is_none() {
            assert_eq!(before, after);
            assert_eq!(*effect, Effect::Keep);
        } else if before.dirty {
            assert_eq!(after.load, Load::Stale);
            assert_eq!(*effect, Effect::Keep);
        } else {
            assert_eq!(after.load, Load::Loading);
            assert!(matches!(effect, Effect::Read(t) if Some(&t.name) == before.target.as_ref()));
        }
    }
    if let Input::Loaded(t, _) | Input::Saved(t, _) = input
        && !before.matches(t)
    {
        assert_eq!(before, after);
        assert_eq!(*effect, Effect::Keep);
    }
    if let Input::Saved(t, _) = input
        && before.matches(t)
        && before.flight == Some(Flight::Edited)
    {
        assert!(after.dirty && !after.saving());
        assert_eq!(*effect, Effect::Keep);
    }
    assert_eq!(after.target.is_none(), after.load == Load::Empty);
    assert!(!after.saving() || after.load == Load::Ready);
    assert!(after.switch.is_none() || after.dirty && after.switch != after.target);
}

#[test]
fn activation_follow_admission() -> Result<(), Box<dyn std::error::Error>> {
    let a: ConfigName = "a.yaml".parse()?;
    let b: ConfigName = "b.yaml".parse()?;
    let mut cases = 0;
    for previous in [None, Some(&a), Some(&b)] {
        for mask in 0..32 {
            let editor = Editor {
                target: Some(a.clone()),
                load: Load::Ready,
                dirty: mask & 1 != 0,
                flight: (mask & 2 != 0).then_some(Flight::Submitted),
                switch: (mask & 4 != 0).then(|| b.clone()),
                ..Editor::default()
            };
            assert_eq!(
                editor.follow_active(previous, &b, mask & 8 != 0, mask & 16 != 0),
                previous != Some(&b) && mask == 0
            );
            cases += 1;
        }
    }
    assert_eq!(cases, 96);
    Ok(())
}

#[test]
fn exhaustive_pipeline_editor_and_recovery() -> Result<(), Box<dyn std::error::Error>> {
    let names = ["a.yaml".parse()?, "b.yaml".parse()?];
    let mut states = vec![Editor::default()];
    let mut ids = HashMap::from([(Editor::default(), 0)]);
    let mut reverse = vec![Vec::new()];
    let mut transitions = 0;
    let mut i = 0;
    while i < states.len() {
        let state = states[i].clone();
        for input in inputs(&state, &names) {
            let mut next = state.clone();
            let effect = next.step(input.clone());
            check(&state, &input, &next, &effect);
            next.generation = 0;
            let id = *ids.entry(next.clone()).or_insert_with(|| {
                reverse.push(Vec::new());
                states.push(next);
                states.len() - 1
            });
            // Recovery cannot depend on another external change or deletion.
            if !matches!(input, Input::Deleted | Input::Changed | Input::Edit) {
                reverse[id].push(i);
            }
            transitions += 1;
        }
        i += 1;
    }
    let mut reached = vec![false; states.len()];
    let mut queue = VecDeque::new();
    for (i, s) in states.iter().enumerate() {
        if s.load == Load::Ready && !s.dirty && !s.saving() && s.switch.is_none() {
            queue.push_back(i);
            reached[i] = true;
        }
    }
    while let Some(id) = queue.pop_front() {
        for &prev in &reverse[id] {
            if !reached[prev] {
                reached[prev] = true;
                queue.push_back(prev);
            }
        }
    }
    assert!(reached.into_iter().all(std::convert::identity));
    assert_eq!((states.len(), transitions), (29, 725));
    Ok(())
}
