//! A geometry audit of a laid-out window: what the headless snapshots and the layout tests check
//! before a render counts as clean.

use std::collections::BTreeMap;

use rune::Runtime;

/// Problems with a laid-out scene: overlapping siblings, collapsed boxes, boxes off the window,
/// boxes spilling out of their parent, and keys under one of the `owned` prefixes used twice.
/// Answers the element count and the problems, one line each.
#[must_use]
pub fn audit<S>(runtime: &Runtime<S>, size: (f32, f32), owned: &[&str]) -> (usize, Vec<String>) {
    audit_within(runtime, size, owned, None)
}

/// [`audit`] of the subtree keyed `layer` alone when one is named: a modal's layer covers the
/// window under it, so only what the modal draws counts.
#[must_use]
pub fn audit_within<S>(
    runtime: &Runtime<S>,
    (width, height): (f32, f32),
    owned: &[&str],
    layer: Option<&str>,
) -> (usize, Vec<String>) {
    let elements = runtime.elements();
    let scoped: Vec<bool> = (0..elements.len())
        .map(|mut index| {
            let Some(layer) = layer else { return true };
            loop {
                if elements[index].key.as_deref() == Some(layer) {
                    return true;
                }
                match elements[index].parent {
                    Some(parent) => index = parent,
                    None => return false,
                }
            }
        })
        .collect();
    let area = |rect: [f32; 4]| rect[2] > 0.01 && rect[3] > 0.01;
    let name = |index: usize| {
        let element = &elements[index];
        element
            .key
            .clone()
            .or_else(|| element.text.clone().map(|text| format!("text {text:?}")))
            .unwrap_or_else(|| format!("{} {}", element.role, element.path))
    };
    let mut problems = Vec::new();
    let mut siblings: BTreeMap<Option<usize>, Vec<usize>> = BTreeMap::new();
    for (index, element) in elements.iter().enumerate() {
        if !scoped[index] || element.exiting || element.opacity <= 0.0 || element.virtual_extent {
            continue;
        }
        let parent_visible = element
            .parent
            .map_or([0.0, 0.0, width, height], |parent| elements[parent].visible);
        let [x, y, w, h] = element.rect;
        let inside_parent = area(parent_visible)
            && x >= parent_visible[0] - 0.5
            && y >= parent_visible[1] - 0.5
            && x <= parent_visible[0] + parent_visible[2] + 0.5
            && y <= parent_visible[1] + parent_visible[3] + 0.5;
        if inside_parent && (w <= 0.01 || h <= 0.01) {
            problems.push(format!("{} has no size: {:?}", name(index), element.rect));
        }
        let visible = element.visible;
        if !area(visible) {
            continue;
        }
        if visible[0] < -0.5
            || visible[1] < -0.5
            || visible[0] + visible[2] > width + 0.5
            || visible[1] + visible[3] > height + 0.5
        {
            problems.push(format!("{} leaves the window: {visible:?}", name(index)));
        }
        if let Some(parent) = element.parent
            && area(parent_visible)
            && (visible[0] < parent_visible[0] - 0.5
                || visible[1] < parent_visible[1] - 0.5
                || visible[0] + visible[2] > parent_visible[0] + parent_visible[2] + 0.5
                || visible[1] + visible[3] > parent_visible[1] + parent_visible[3] + 0.5)
        {
            problems.push(format!(
                "{} spills out of {}: {visible:?} in {parent_visible:?}",
                name(index),
                name(parent)
            ));
        }
        siblings.entry(element.parent).or_default().push(index);
    }
    // Only the keys under `owned`: kit controls key their parts (`input`, `value`) per control.
    let mut keys: BTreeMap<&str, usize> = BTreeMap::new();
    for (element, _) in elements.iter().zip(&scoped).filter(|(_, scoped)| **scoped) {
        if let Some(key) = &element.key
            && owned.contains(&key.split('/').next().unwrap_or_default())
        {
            *keys.entry(key.as_str()).or_default() += 1;
        }
    }
    for (key, count) in keys {
        if count > 1 {
            problems.push(format!("{key} is keyed {count} times"));
        }
    }
    for group in siblings.values() {
        for (at, &left) in group.iter().enumerate() {
            for &right in &group[at + 1..] {
                let (a, b) = (elements[left].visible, elements[right].visible);
                let overlap_x = (a[0] + a[2]).min(b[0] + b[2]) - a[0].max(b[0]);
                let overlap_y = (a[1] + a[3]).min(b[1] + b[3]) - a[1].max(b[1]);
                if overlap_x > 0.5 && overlap_y > 0.5 {
                    problems.push(format!(
                        "{} overlaps {} by {overlap_x:.1}x{overlap_y:.1}",
                        name(left),
                        name(right)
                    ));
                }
            }
        }
    }
    (scoped.iter().filter(|scoped| **scoped).count(), problems)
}
