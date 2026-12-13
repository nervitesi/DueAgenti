//! Illustrazioni vettoriali: la ricetta JSON chiesta ai modelli, la sua resa come risorsa
//! Android e le rifiniture successive.

use super::*;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::engine) struct VectorRecipe {
    pub(super) top: String,
    pub(super) bottom: String,
    pub(super) paths: Vec<VectorPath>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct VectorPath {
    pub(super) color: String,
    pub(super) d: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct VectorRefinement {
    top: Option<String>,
    bottom: Option<String>,
    #[serde(default)]
    replace: BTreeMap<usize, Vec<VectorPath>>,
    #[serde(default)]
    append: Vec<VectorPath>,
}

impl VectorRecipe {
    pub(super) fn from_rendered(xml: &str) -> Result<Self> {
        static GRADIENT: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r##"android:startColor="(#[[:xdigit:]]+)" android:endColor="(#[[:xdigit:]]+)""##,
            )
            .unwrap()
        });
        static SHAPE: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r##"<path android:fillColor="(#[[:xdigit:]]+)" android:pathData="([^"]+)"/>"##,
            )
            .unwrap()
        });
        let colors = GRADIENT
            .captures(xml)
            .context("Gradiente vettoriale non riconosciuto")?;
        let paths = SHAPE
            .captures_iter(xml)
            .map(|c| VectorPath {
                color: c[1].into(),
                d: c[2].into(),
            })
            .collect();
        let recipe = Self {
            top: colors[1].into(),
            bottom: colors[2].into(),
            paths,
        };
        // The renderer owns these files. Reject an unknown element instead of dropping it on round-trip.
        ensure!(
            recipe.render()?.trim() == xml.replace("\r\n", "\n").trim(),
            "La risorsa contiene elementi esterni al formato di DueAgenti"
        );
        Ok(recipe)
    }

    pub(super) fn refine(&self, changes: VectorRefinement) -> Result<String> {
        let mut next = self.clone();
        if let Some(top) = changes.top {
            next.top = top;
        }
        if let Some(bottom) = changes.bottom {
            next.bottom = bottom;
        }
        for (index, shapes) in changes.replace.into_iter().rev() {
            ensure!(index < self.paths.len(), "Indice di forma sconosciuto");
            next.paths.splice(index..=index, shapes);
        }
        next.paths.extend(changes.append);
        let xml = next.render()?;
        ensure!(xml != self.render()?, "Disegno invariato");
        Ok(xml)
    }

    pub(super) fn from_reply(raw: &str) -> Result<Self> {
        let body = raw
            .find('{')
            .zip(raw.rfind('}'))
            .filter(|(start, end)| end > start)
            .map_or(raw, |(start, end)| &raw[start..=end]);
        match serde_json::from_str(body) {
            Ok(recipe) => Ok(recipe),
            Err(error) if error.is_eof() => {
                // Keep the complete shapes when the model stops in the middle of the next one.
                Ok(serde_json::from_str(&format!("{body}]}}"))?)
            }
            Err(error) => Err(error.into()),
        }
    }

    pub(super) fn render(&self) -> Result<String> {
        self.draw(true, 720)
    }

    pub(in crate::engine) fn draw(&self, android: bool, height: u16) -> Result<String> {
        fn color(value: &str) -> bool {
            value.strip_prefix('#').is_some_and(|value| {
                matches!(value.len(), 6 | 8) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
        }
        ensure!(
            color(&self.top) && color(&self.bottom) && (3..=24).contains(&self.paths.len()),
            "Il disegno richiede due colori e da 3 a 24 forme"
        );
        fn svg_color(value: &str) -> String {
            if value.len() == 9 {
                format!("#{}{}", &value[3..], &value[1..3])
            } else {
                value.to_owned()
            }
        }
        let mut xml = if android {
            format!(
                r#"<vector xmlns:android="http://schemas.android.com/apk/res/android"
    xmlns:aapt="http://schemas.android.com/aapt" android:width="360dp" android:height="{height}dp"
    android:viewportWidth="360" android:viewportHeight="{height}">
    <path android:pathData="M0,0 H360 V{height} H0 Z">
        <aapt:attr name="android:fillColor">
            <gradient android:type="linear" android:startX="0" android:startY="0" android:endX="0" android:endY="{height}" android:startColor="{}" android:endColor="{}"/>
        </aapt:attr>
    </path>
"#,
                self.top, self.bottom
            )
        } else {
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 360 {height}">
<defs><linearGradient id="bg" x2="0" y2="1"><stop stop-color="{}"/><stop offset="1" stop-color="{}"/></linearGradient></defs>
<rect width="360" height="{height}" fill="url(#bg)"/>
"#,
                svg_color(&self.top),
                svg_color(&self.bottom)
            )
        };
        for path in &self.paths {
            let data = path.d.trim();
            ensure!(
                color(&path.color)
                    && data.starts_with(['M', 'm'])
                    && data.len() <= 1400
                    && data
                        .bytes()
                        .all(|b| b.is_ascii_digit()
                            || b"MmLlHhVvCcSsQqTtAaZzEe +,-.\n\t\r".contains(&b)),
                "Forma vettoriale non valida"
            );
            let data = data.split_whitespace().collect::<Vec<_>>().join(" ");
            if android {
                xml.push_str(&format!(
                    "    <path android:fillColor=\"{}\" android:pathData=\"{data}\"/>\n",
                    path.color
                ));
            } else {
                xml.push_str(&format!(
                    "    <path fill=\"{}\" d=\"{data}\"/>\n",
                    svg_color(&path.color)
                ));
            }
        }
        xml.push_str(if android { "</vector>\n" } else { "</svg>\n" });
        Ok(xml)
    }
}
