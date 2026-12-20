/// Incrementally strips `<plan_update>...</plan_update>` blocks from streamed LLM deltas
/// so structured JSON metadata is never spoken aloud by TTS, even when tags split across chunks.
#[derive(Default)]
pub(crate) struct PlanTagFilter {
    pending: String,
    in_tag: bool,
}

impl PlanTagFilter {
    const OPEN_TAG: &'static str = "<plan_update>";
    const CLOSE_TAG: &'static str = "</plan_update>";

    pub(crate) fn push(&mut self, delta: &str) -> String {
        self.pending.push_str(delta);
        let mut out = String::new();
        loop {
            if self.in_tag {
                if let Some(end_idx) = self.pending.find(Self::CLOSE_TAG) {
                    self.pending.drain(..end_idx + Self::CLOSE_TAG.len());
                    self.in_tag = false;
                } else {
                    let keep = Self::CLOSE_TAG.len().saturating_sub(1);
                    if self.pending.len() > keep {
                        let cut = self.pending.len() - keep;
                        let cut = self.pending.ceil_char_boundary(cut);
                        self.pending.drain(..cut);
                    }
                    break;
                }
            } else if let Some(start_idx) = self.pending.find(Self::OPEN_TAG) {
                out.push_str(&self.pending[..start_idx]);
                self.pending.drain(..start_idx + Self::OPEN_TAG.len());
                self.in_tag = true;
            } else {
                let mut hold_from = self.pending.len();
                for (byte_idx, ch) in self.pending.char_indices().rev() {
                    if ch == '<' {
                        let suffix = &self.pending[byte_idx..];
                        if Self::OPEN_TAG.starts_with(suffix) {
                            hold_from = byte_idx;
                        }
                        break;
                    }
                    if self.pending.len() - byte_idx >= Self::OPEN_TAG.len() {
                        break;
                    }
                }
                if hold_from > 0 {
                    out.push_str(&self.pending[..hold_from]);
                    self.pending.drain(..hold_from);
                }
                break;
            }
        }
        out
    }

    pub(crate) fn finish(&mut self) -> String {
        if self.in_tag {
            self.pending.clear();
            String::new()
        } else {
            std::mem::take(&mut self.pending)
        }
    }
}

/// Incremental clause/sentence chunker for low-latency streaming TTS.
/// Flushes the first clause early on comma/colon/dash after >= 8 words so
/// Piper begins speaking as soon as the first natural phrase arrives.
#[derive(Default)]
pub struct ClauseChunker {
    buf: String,
    emitted_count: usize,
}

impl ClauseChunker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_delta(&mut self, delta: &str) -> Vec<String> {
        self.buf.push_str(delta);
        let mut out = Vec::new();
        while let Some(cut) = self.find_cut_index() {
            let chunk = self.buf[..cut].trim().to_string();
            self.buf.drain(..cut);
            let trimmed_start = self.buf.trim_start().len();
            let lead = self.buf.len() - trimmed_start;
            if lead > 0 {
                self.buf.drain(..lead);
            }
            if !chunk.is_empty() {
                self.emitted_count += 1;
                out.push(chunk);
            }
        }
        out
    }

    pub fn finish(&mut self) -> Option<String> {
        let tail = self.buf.trim().to_string();
        self.buf.clear();
        if tail.is_empty() {
            None
        } else {
            self.emitted_count += 1;
            Some(tail)
        }
    }

    fn find_cut_index(&self) -> Option<usize> {
        let chars: Vec<(usize, char)> = self.buf.char_indices().collect();
        for (i, &(byte_idx, ch)) in chars.iter().enumerate() {
            if ch == '\n' {
                return Some(byte_idx + ch.len_utf8());
            }
            if matches!(ch, '.' | '!' | '?' | '…') {
                // Keep decimal numbers like `1.5` intact.
                if ch == '.'
                    && i > 0
                    && i + 1 < chars.len()
                    && chars[i - 1].1.is_ascii_digit()
                    && chars[i + 1].1.is_ascii_digit()
                {
                    continue;
                }
                let next_is_space = i + 1 < chars.len() && chars[i + 1].1.is_whitespace();
                if next_is_space {
                    return Some(byte_idx + ch.len_utf8());
                }
            }
            // Early first-clause flush on comma/semicolon/colon/em-dash after >= 8 words.
            if self.emitted_count == 0 && matches!(ch, ',' | ';' | ':' | '—') {
                let next_is_space = i + 1 < chars.len() && chars[i + 1].1.is_whitespace();
                if next_is_space {
                    let prefix = &self.buf[..byte_idx];
                    if prefix.split_whitespace().count() >= 8 {
                        return Some(byte_idx + ch.len_utf8());
                    }
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clause_chunker_flushes_first_long_clause_early_and_preserves_decimals() {
        let mut chunker = ClauseChunker::new();
        let c1 =
            chunker.push_delta("Мы можем сделать три тарифа для бизнеса с оплатой по локациям, ");
        assert_eq!(
            c1,
            vec!["Мы можем сделать три тарифа для бизнеса с оплатой по локациям,"]
        );
        let c2 = chunker.push_delta("цена около 1.5 тысяч. Проверим биллинг? ");
        assert_eq!(c2, vec!["цена около 1.5 тысяч.", "Проверим биллинг?"]);
        assert_eq!(chunker.finish(), None);
    }

    #[test]
    fn plan_tag_filter_strips_split_plan_update_tags() {
        let mut filter = PlanTagFilter::default();
        let mut out = String::new();
        for chunk in [
            "Отлично, делаем по локациям. ",
            "<plan_",
            "update>{\"goal\":\"Per-location ",
            "pricing\"}</plan_",
            "update> Продолжим?",
        ] {
            out.push_str(&filter.push(chunk));
        }
        out.push_str(&filter.finish());
        assert_eq!(out, "Отлично, делаем по локациям.  Продолжим?");
    }
}
