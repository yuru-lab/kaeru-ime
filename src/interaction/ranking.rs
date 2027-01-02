//! Rank the settled popup after handing full conversion to Space. Generation
//! order is local to each producer; raw scores from different prompts never mix.
use kaeru_engine::{
    decoder::Completion,
    ranking::{rank, Evidence},
    CandidateItem,
};

pub(crate) struct Popup<'a> {
    pub converted: Vec<String>,
    pub reading: &'a str,
    pub confidence: f32,
    pub protected: usize,
    pub incomplete_prefix: bool,
}

impl<'a> Popup<'a> {
    #[cfg(test)]
    pub fn new(converted: Vec<String>, reading: &'a str) -> Self {
        Self {
            converted,
            reading,
            confidence: 0.,
            protected: 0,
            incomplete_prefix: false,
        }
    }

    pub fn rank(
        self,
        prefix: Vec<String>,
        priors: &[f32],
        rescored: &[CandidateItem],
        extra: &[Completion],
        limit: usize,
    ) -> Vec<String> {
        let mut rows = Vec::with_capacity(self.converted.len() + prefix.len() + extra.len());
        let anchor = self
            .converted
            .first()
            .map(String::as_str)
            .unwrap_or_default();
        let known = prefix.iter().any(|p| p == anchor);
        let kata = super::to_katakana(self.reading);
        let phonetic = anchor == self.reading || anchor == kata;
        let strength = if known {
            1.0
        } else if phonetic {
            0.68
        } else {
            0.90
        };
        let len = self.reading.chars().count().max(1) as f32;
        for (i, text) in self.converted.iter().enumerate() {
            rows.push((
                text.as_str(),
                Evidence {
                    anchor: i == 0,
                    protected: i < self.protected,
                    prior: if i == 0 {
                        strength
                    } else {
                        0.68 / (1. + 0.24 * i as f32)
                    },
                    cost: if i != 0 && (text == self.reading || text == &kata) {
                        0.15
                    } else {
                        0.
                    },
                    ..Evidence::default()
                },
            ));
        }

        // The contextual predictor already scores these lexical surfaces.
        // Remove the prior before comparing suffix scores from the same prompt.
        let delta = |i: usize| -> Option<f32> {
            let raw = priors.get(i)?;
            let scored = rescored.iter().find(|c| c.text == prefix[i])?;
            let d = scored.score - raw;
            d.is_finite().then_some(d)
        };
        let deltas: Vec<_> = (0..prefix.len()).map(delta).collect();
        for (i, text) in prefix.iter().enumerate() {
            if text == anchor {
                continue;
            }
            let lexical = priors.get(i).copied().unwrap_or(0.);
            let other = deltas
                .iter()
                .enumerate()
                .filter_map(|(j, &d)| (j != i).then_some(d).flatten())
                .reduce(f32::max);
            let margin = deltas[i].zip(other).map_or(0., |(d, next)| (d - next) / 4.);
            let model = extra
                .iter()
                .filter(|c| c.text.starts_with(text) && c.mean_log_prob.is_finite())
                .map(|c| c.mean_log_prob.exp())
                .fold(0., f32::max);
            let suffix = text
                .strip_prefix(anchor)
                .map_or(0, |tail| tail.chars().count());
            // Charge for untyped suffix even when `text` converts `anchor` to kanji (`しんかんせ` ->
            // `新幹線` or `新幹線運行管理システム`) instead of sharing a literal surface prefix.
            let untyped = if suffix > 0 {
                suffix
            } else {
                let shared = anchor
                    .chars()
                    .zip(text.chars())
                    .take_while(|(a, b)| a == b)
                    .count();
                text.chars().count().saturating_sub(shared).max(1)
            };
            let coverage = len / (len + untyped as f32);
            // Require either a literal prefix extension (`suffix > 0`) OR an explicit
            // lexicon-verified incomplete mid-word prefix (`self.incomplete_prefix`).
            // Never let `phonetic` alone or low-margin homophones get hijacked by unrelated words.
            let extends = !known
                && !self.converted.contains(text)
                && (suffix > 0 || self.incomplete_prefix);
            let prior = 0.67 / (1. + 0.22 * i as f32) + 0.08 * lexical.clamp(-2., 2.);
            let corroborated = extends && model > 0.;
            // Both prompts use the same left context. Avoid counting it twice.
            let context = if extends && suffix > 0 && phonetic && model == 0. {
                margin
            } else {
                margin.clamp(-0.15, 0.)
            };
            rows.push((
                text.as_str(),
                Evidence {
                    prior: if corroborated {
                        prior.max(0.68)
                    } else if model > 0. {
                        prior.max(0.55)
                    } else {
                        prior
                    },
                    model,
                    context,
                    cost: (if corroborated {
                        0.30
                    } else if phonetic && model > 0. {
                        0.8
                    } else {
                        0.15
                    }) * (1. - coverage),
                    corroborated,
                    ..Evidence::default()
                },
            ));
        }
        for c in extra {
            // The same completion from two paths has already contributed its
            // evidence to the dictionary entry. Do not count it twice.
            if prefix.contains(&c.text) || self.converted.contains(&c.text) {
                continue;
            }
            let extra_len = c
                .text
                .strip_prefix(anchor)
                .unwrap_or(&c.text)
                .chars()
                .count() as f32;
            rows.push((
                &c.text,
                Evidence {
                    prior: 0.38,
                    model: c.mean_log_prob.exp(),
                    cost: 0.36 * extra_len / (len + extra_len),
                    ..Evidence::default()
                },
            ));
        }
        let effective_confidence = if self.incomplete_prefix {
            0.0
        } else {
            self.confidence
        };
        rank(rows.iter().copied(), effective_confidence)
            .into_iter()
            .take(limit)
            .map(|i| rows[i].0.to_owned())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_registrations_keep_their_order_after_popup_rescoring() {
        let mut popup = Popup::new(vec!["箸".into(), "波志".into(), "橋".into()], "はし");
        popup.protected = 2;
        let words = popup.rank(
            vec!["橋".into(), "箸".into(), "波志".into()],
            &[5., 1., 1.],
            &[],
            &[],
            3,
        );
        assert_eq!(words, ["箸", "波志", "橋"]);
    }

    #[test]
    fn context_can_reverse_the_choice_without_extra_generation() {
        let first = |a, b| {
            let item = |text: &str, score| CandidateItem {
                text: text.into(),
                source: "lexicon_prefix".into(),
                score,
                edit_kind: kaeru_engine::EditKind::Exact,
                reading_verified: true,
            };
            Popup::new(vec!["ありが".into()], "ありが").rank(
                vec!["ありがとう".into(), "ありがたい".into()],
                &[1., 1.],
                &[item("ありがとう", a), item("ありがたい", b)],
                &[],
                1,
            )
        };
        assert_eq!(first(-1., -6.), ["ありがとう"]);
        assert_eq!(first(-6., -1.), ["ありがたい"]);
        assert_eq!(first(-1., -1.), ["ありが"]);
        assert_eq!(first(f32::NAN, -1.), ["ありが"]);
    }

    #[test]
    fn corroborated_kanji_prefix_completion_leads_incomplete_prefix_only() {
        let comp = Completion {
            text: "新幹線".into(),
            mean_log_prob: -0.3,
        };
        let mut incomplete = Popup::new(vec!["しんかんせ".into()], "しんかんせ");
        incomplete.confidence = 0.8;
        incomplete.incomplete_prefix = true;
        assert_eq!(
            incomplete.rank(
                vec!["新幹線".into()],
                &[-1.5],
                &[],
                std::slice::from_ref(&comp),
                2
            ),
            ["新幹線", "しんかんせ"]
        );

        // Complete words (`して`, `ます`, `でも`) and low-confidence homophones (`構成`) MUST NEVER
        // be hijacked by unrelated completions when `incomplete_prefix == false`.
        for (anchor, reading, intruder, conf) in [
            ("して", "して", "シティー", 0.5),
            ("ます", "ます", "マスカレード", 0.5),
            ("でも", "でも", "デモンストレーション", 0.5),
            ("構成", "こうせい", "厚生労働省", 0.1),
        ] {
            let mut complete = Popup::new(vec![anchor.into()], reading);
            complete.confidence = conf;
            complete.incomplete_prefix = false;
            let extra = Completion {
                text: intruder.into(),
                mean_log_prob: -0.2,
            };
            assert_eq!(
                complete.rank(vec![intruder.into()], &[1.0], &[], &[extra], 2)[0],
                anchor,
                "complete word `{anchor}` must not be displaced by unrelated `{intruder}`"
            );
        }

        // Without CharLM corroboration, even an incomplete prefix keeps the anchor at Rank #1
        let mut uncorroborated = Popup::new(vec!["しんかんせ".into()], "しんかんせ");
        uncorroborated.incomplete_prefix = true;
        assert_eq!(
            uncorroborated.rank(
                vec!["新幹線".into()],
                &[-1.5],
                &[],
                &[],
                2,
            ),
            ["しんかんせ", "新幹線"]
        );
    }

    #[test]
    fn excluding_non_anchor_literals_lets_prefix_completions_rank_cleanly() {
        let popup = Popup::new(vec!["顔".into()], "かお");
        let ranked = popup.rank(
            vec!["顔文字".into(), "顔合わせ".into()],
            &[0.5, 0.4],
            &[],
            &[],
            4,
        );
        assert_eq!(ranked[0], "顔");
        assert!(ranked.contains(&"顔文字".to_string()));
        assert!(ranked.contains(&"顔合わせ".to_string()));
    }
}
