//! Deterministic Smart-mode deck (HTML + Tailwind + Chart.js) in the delimiter format the
//! Smart generator asks for. The slide count and title/TOC switches are read back from
//! the prompt, so the reply always passes the generator's structural validation.

use regex::Regex;

fn flag(prompt: &str, label: &str) -> bool {
    Regex::new(&format!(r"{}:\s*(True|true)", regex::escape(label)))
        .is_ok_and(|re| re.is_match(prompt))
}

fn count(prompt: &str) -> usize {
    Regex::new(r"Generate exactly (\d+) total slides")
        .ok()
        .and_then(|re| re.captures(prompt))
        .and_then(|c| c[1].parse().ok())
        .unwrap_or(3)
}

const SECTION: &str = r#"class="relative h-[720px] w-[1280px] overflow-hidden bg-slate-900 text-white""#;

fn section(kind: &str, title: &str, body: &str) -> String {
    format!(
        "<!-- SLIDE_START -->\n<section data-slide-type=\"{kind}\" data-slide-title=\"{title}\" {SECTION}>\n\
         <div class=\"flex h-full w-full min-w-0 flex-col gap-6 p-16\">\n\
         <h2 class=\"text-[43px] font-bold leading-tight break-words\">{title}</h2>\n{body}\n</div>\n</section>\n<!-- SLIDE_END -->\n"
    )
}

fn chart(n: usize) -> String {
    format!(
        "<canvas id=\"chart-a1b2c{n}\" width=\"900\" height=\"380\"></canvas><script>(() => {{ \
         const canvas = document.querySelector('#chart-a1b2c{n}'); if (!canvas) return; \
         new Chart(canvas, {{ type: 'bar', data: {{ labels: ['Europe', 'North America', 'Asia Pacific'], \
         datasets: [{{ label: 'Volume (Mt)', data: [3.4, 1.9, 2.2], backgroundColor: ['#38bdf8', '#818cf8', '#f472b6'] }}] }}, \
         options: {{ responsive: false, animation: false, plugins: {{ datalabels: {{ anchor: 'end', align: 'end' }} }} }} }}); }})();</script>"
    )
}

/// Build the deck for a Smart generation prompt.
#[must_use]
pub fn deck(prompt: &str) -> String {
    let total = count(prompt).max(1);
    let mut kinds: Vec<&str> = Vec::new();
    if flag(prompt, "Include title slide") {
        kinds.push("title");
    }
    if flag(prompt, "Include a visible table-of-contents slide") && kinds.len() < total {
        kinds.push("toc");
    }
    while kinds.len() < total {
        kinds.push(if kinds.len() + 1 == total && total > 2 { "closing" } else { "content" });
    }
    kinds.truncate(total);
    let mut out = String::from("<!-- PRESENTATION_TITLE: Coffee Market Overview -->\n");
    let mut content_no = 0;
    for (i, kind) in kinds.iter().enumerate() {
        out.push_str(&match *kind {
            "title" => section("title", "Coffee Market Overview",
                "<p class=\"text-[24px] text-slate-300 break-words\">Growth, formats and regional volume</p>"),
            "toc" => section("toc", "Agenda",
                "<ol class=\"flex flex-col gap-3 text-[24px]\"><li>Market size</li><li>Regional volume</li><li>Next steps</li></ol>"),
            "closing" => section("closing", "Next steps",
                "<ul class=\"flex flex-col gap-3 text-[24px]\"><li>Expand cold brew</li><li>Pilot capsule subscriptions</li></ul>"),
            _ => {
                content_no += 1;
                if content_no == 1 {
                    section("content", "Regional volume", &format!(
                        "<div class=\"flex min-h-0 flex-row gap-8\"><p class=\"w-[260px] text-[20px] text-slate-300 break-words\">Asia Pacific grows fastest at 6.8%.</p>{}</div>",
                        chart(i)))
                } else {
                    section("content", &format!("Key point {content_no}"),
                        "<p class=\"text-[24px] text-slate-300 break-words\">Specialty coffee is 41% of retail value.</p>")
                }
            }
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn honours_count_and_flags() {
        let p = "Generate exactly 4 total slides.\nInclude title slide: True\nInclude a visible table-of-contents slide: True";
        let d = deck(p);
        assert_eq!(d.matches("<!-- SLIDE_START -->").count(), 4);
        assert!(d.contains("data-slide-type=\"toc\""));
        assert!(d.contains("new Chart("));
    }
}
