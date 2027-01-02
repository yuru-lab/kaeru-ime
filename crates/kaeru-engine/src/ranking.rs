//! Evidence-based ranking for typing-popup prediction/completion blending (`Popup::rank`).
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Default)]
pub struct Evidence {
    pub prior: f32,
    pub model: f32,
    pub context: f32,
    pub cost: f32,
    pub anchor: bool,
    pub protected: bool,
    pub repair: bool,
    pub corroborated: bool,
}

fn bounded(x: f32) -> f32 {
    if x.is_finite() {
        x.clamp(-1., 1.)
    } else {
        0.
    }
}

impl Evidence {
    fn score(self, confidence: f32) -> f32 {
        bounded(self.prior)
            + 0.55 * bounded(self.model)
            + 0.8 * bounded(self.context)
            + if self.anchor {
                0.6 * bounded(confidence).max(0.)
            } else {
                0.
            }
            - bounded(self.cost).max(0.)
    }
}

/// Return indices into the original list, preserving the provenance used on commit.
/// A tie or a small change in an unsupported prior cannot displace a full conversion.
pub fn rank<'a>(
    rows: impl IntoIterator<Item = (&'a str, Evidence)>,
    confidence: f32,
) -> Vec<usize> {
    let rows = rows.into_iter();
    let n = rows.size_hint().0;
    let mut seen = HashMap::<&str, usize>::with_capacity(n);
    let mut unique: Vec<(usize, &str, Evidence, f32)> = Vec::with_capacity(n);
    for (i, (text, e)) in rows.enumerate() {
        if text.is_empty() {
            continue;
        }
        let score = e.score(confidence);
        let index = *seen.entry(text).or_insert(unique.len());
        if index == unique.len() {
            unique.push((i, text, e, score));
        } else {
            let (_, _, other, old) = unique[index];
            // The first explicit choice owns the surface, including commit metadata.
            if other.protected {
                continue;
            }
            if (e.protected, e.anchor, !e.repair, score)
                > (other.protected, other.anchor, !other.repair, old)
            {
                unique[index] = (i, text, e, score);
            }
        }
    }
    unique.sort_unstable_by(|a, b| {
        // Protected rows arrive in registration order, before calculator delegates.
        if a.2.protected && b.2.protected {
            return a.0.cmp(&b.0);
        }
        b.2.protected
            .cmp(&a.2.protected)
            .then_with(|| b.3.total_cmp(&a.3))
            .then_with(|| a.2.repair.cmp(&b.2.repair))
            .then_with(|| bounded(a.2.cost).total_cmp(&bounded(b.2.cost)))
            .then_with(|| a.1.cmp(b.1))
    });
    let anchor = unique.iter().find(|r| r.2.anchor).map(|r| r.3);
    let leader = unique.iter().position(|&(_, _, e, score)| {
        e.protected
            || ((!e.repair || e.corroborated)
                && (e.anchor
                    || anchor.is_none_or(|base| {
                        score > base + 0.08 && (bounded(e.context) > 0. || e.corroborated)
                    })))
    });
    if let Some(pos) = leader {
        unique[..=pos].rotate_right(1);
    }
    unique.into_iter().map(|r| r.0).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn equal_scores_are_independent_of_source_order() {
        for abc in ["あいう", "あうい", "いあう", "いうあ", "うあい", "ういあ"] {
            let texts: Vec<_> = abc.chars().map(|c| c.to_string()).collect();
            let order = rank(texts.iter().map(|t| (t.as_str(), Evidence::default())), 0.);
            assert_eq!(
                order.iter().map(|&i| texts[i].as_str()).collect::<String>(),
                "あいう"
            );
        }
    }
}
