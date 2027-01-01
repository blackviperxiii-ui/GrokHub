//! The placeholders in the presets' own G-code, such as
//! `{if max_layer_z < printable_height}` and `[bed_temperature_initial_layer]`.
//!
//! PrusaSlicer and CuraEngine don't know the names the Creality presets use,
//! so this fills them in first. It covers what those presets need and stops at
//! anything it can't work out: a printer must not get half a start sequence.

use std::collections::BTreeMap;

use super::settings::{plain, Settings};

#[derive(Debug, Clone, PartialEq)]
enum Value {
    Number(f64),
    Text(String),
    List(Vec<f64>),
}

impl Value {
    fn number(&self) -> Result<f64, String> {
        match self {
            Self::Number(n) => Ok(*n),
            Self::Text(t) => t.trim().parse().map_err(|_| format!("`{t}` is no number")),
            Self::List(list) => list.first().copied().ok_or_else(|| "an empty list".into()),
        }
    }

    fn truth(&self) -> Result<bool, String> {
        Ok(self.number()? != 0.0)
    }

    fn print(&self) -> Result<String, String> {
        match self {
            Self::Text(t) => Ok(t.clone()),
            _ => self.number().map(plain),
        }
    }
}

/// What a sliced part looks like before it is sliced.
pub(super) struct Part {
    pub min: [f64; 3],
    pub max: [f64; 3],
    /// Milliseconds since 1970, for the date some printers log.
    pub now_ms: u64,
}

/// The names a template can use.
pub(super) struct Names {
    settings: BTreeMap<String, String>,
    known: BTreeMap<&'static str, Value>,
}

impl Names {
    pub fn new(settings: &Settings<'_>, part: &Part) -> Self {
        let mut known = BTreeMap::new();
        let mut number = |key, value: Option<f64>| {
            if let Some(value) = value {
                known.insert(key, Value::Number(value));
            }
        };
        let bed = &settings.bed;
        let rest = (part.max[2] - settings.first_layer).max(0.0) / settings.layer;
        let layers = 1.0 + (rest - 1e-6).ceil().max(0.0);
        let top = settings.first_layer + (layers - 1.0) * settings.layer;
        for key in [
            "bed_temperature_initial_layer",
            "bed_temperature_initial_layer_single",
            "first_layer_bed_temperature",
        ] {
            number(key, settings.bed_temperature(true));
        }
        number("bed_temperature", settings.bed_temperature(false));
        let nozzle = settings.nozzle_temperature(true);
        number("nozzle_temperature_initial_layer", nozzle);
        number("first_layer_temperature", nozzle);
        number("total_layer_count", Some(layers));
        number("max_layer_z", Some(top));
        number("max_print_height", Some(bed.size[2]));
        number("first_layer_height", Some(settings.first_layer));
        // Filament G-code runs once, before the first layer.
        number("layer_z", Some(settings.first_layer));
        number("layer_num", Some(0.0));
        for key in [
            "initial_extruder",
            "initial_tool",
            "initial_no_support_extruder",
            "current_extruder",
        ] {
            number(key, Some(0.0));
        }
        number("z_offset", Some(settings.number("z_offset").unwrap_or(0.0)));
        let flow = settings.speed("outer_wall_speed", 60.0)
            * settings.width("outer_wall_line_width")
            * settings.layer;
        let most = settings
            .number("filament_max_volumetric_speed")
            .unwrap_or(flow);
        number("outer_wall_volumetric_speed", Some(flow.min(most)));
        let brim = settings.brim().unwrap_or(0.0);
        let [x0, y0, _] = part.min;
        let [x1, y1, _] = part.max;
        for (key, list) in [
            ("first_layer_print_min", vec![x0 - brim, y0 - brim]),
            ("first_layer_print_max", vec![x1 + brim, y1 + brim]),
            (
                "first_layer_print_size",
                vec![x1 - x0 + 2.0 * brim, y1 - y0 + 2.0 * brim],
            ),
            ("print_bed_min", bed.min.to_vec()),
            (
                "print_bed_max",
                vec![bed.min[0] + bed.size[0], bed.min[1] + bed.size[1]],
            ),
            ("position", vec![x0, y0, top]),
        ] {
            known.insert(key, Value::List(list));
        }
        // `2026-04-20T17:00:00Z`; the presets pad each part the same way.
        let now = crate::net_log::iso_utc(part.now_ms);
        for (key, range) in [
            ("year", 0..4),
            ("month", 5..7),
            ("day", 8..10),
            ("hour", 11..13),
            ("minute", 14..16),
            ("second", 17..19),
        ] {
            known.insert(key, Value::Text(now[range].to_string()));
        }
        Self {
            settings: settings.all(),
            known,
        }
    }

    fn get(&self, name: &str) -> Result<Value, String> {
        if let Some(value) = self.known.get(name) {
            return Ok(value.clone());
        }
        let text = self.settings.get(name);
        let text = text.ok_or_else(|| format!("`{name}` is unknown"))?;
        Ok(text
            .trim()
            .parse()
            .map_or_else(|_| Value::Text(text.clone()), Value::Number))
    }
}

/// Warn when support extrusion on layers 1–3 comes within this many mm of model.
pub const SUPPORT_NEAR_MODEL_MM: f64 = 0.30;

/// Scan sliced G-code for support that sits too close to the model on layers 1–3.
/// Returns a plain-language warning, or `None` when the toolpaths look clear.
pub fn support_near_model_warning(gcode: &str) -> Option<String> {
    #[derive(Clone, Copy, PartialEq)]
    enum Role {
        Model,
        Support,
        Other,
    }
    let mut role = Role::Other;
    let mut layer: u32 = 0;
    let mut saw_layer_marker = false;
    let mut model: Vec<(f64, f64, u32)> = Vec::new();
    let mut support: Vec<(f64, f64, u32)> = Vec::new();
    let mut x = 0.0_f64;
    let mut y = 0.0_f64;
    for raw in gcode.lines() {
        let line = raw.trim();
        let upper = line.to_ascii_uppercase();
        if upper.starts_with(";LAYER:") || upper.starts_with(";LAYER_CHANGE") {
            if saw_layer_marker {
                layer = layer.saturating_add(1);
            } else {
                saw_layer_marker = true;
                layer = 1;
            }
            continue;
        }
        if let Some(rest) = upper.strip_prefix(";Z:") {
            if let Ok(value) = rest.trim().parse::<f64>() {
                if !saw_layer_marker && value > 0.0 {
                    // First real layer height marks layer 1 when ;LAYER is absent.
                    layer = 1;
                    saw_layer_marker = true;
                }
            }
            continue;
        }
        if upper.starts_with(";TYPE:") || upper.starts_with(";FEATURE:") {
            let label = upper.split_once(':').map(|(_, v)| v.trim()).unwrap_or("");
            role = if label.contains("SUPPORT") {
                Role::Support
            } else if matches!(
                label,
                "WALL-OUTER"
                    | "WALL-INNER"
                    | "OUTER WALL"
                    | "INNER WALL"
                    | "SKIN"
                    | "TOP SURFACE"
                    | "BOTTOM SURFACE"
                    | "SOLID INFILL"
                    | "INTERNAL INFILL"
                    | "SPARSE INFILL"
                    | "INFILL"
                    | "BRIDGE"
                    | "OVERHANG"
            ) || label.contains("WALL")
                || label.contains("INFILL")
                || label.contains("SKIN")
            {
                Role::Model
            } else {
                Role::Other
            };
            continue;
        }
        if layer == 0 || layer > 3 || !upper.starts_with('G') {
            continue;
        }
        let mut nx = x;
        let mut ny = y;
        let mut has_e = false;
        let mut extruding = false;
        for token in upper.split_whitespace().skip(1) {
            let (key, value) = token.split_at(1);
            let Ok(number) = value.parse::<f64>() else {
                continue;
            };
            match key {
                "X" => nx = number,
                "Y" => ny = number,
                "E" => {
                    has_e = true;
                    extruding = number > 0.0;
                }
                _ => {}
            }
        }
        if has_e && extruding {
            match role {
                Role::Model => model.push((nx, ny, layer)),
                Role::Support => support.push((nx, ny, layer)),
                Role::Other => {}
            }
        }
        x = nx;
        y = ny;
    }
    let mut closest = f64::INFINITY;
    for &(sx, sy, sl) in &support {
        for &(mx, my, ml) in &model {
            if sl != ml {
                continue;
            }
            let d = ((sx - mx).hypot(sy - my)).abs();
            if d < closest {
                closest = d;
            }
            if d < SUPPORT_NEAR_MODEL_MM {
                return Some(format!(
                    "Support on layers 1–3 comes within {d:.2} mm of the model and may fuse moving parts."
                ));
            }
        }
    }
    let _ = closest;
    None
}

/// `template` with every placeholder filled in.
pub(super) fn render(template: &str, names: &Names) -> Result<String, String> {
    let mut out = String::with_capacity(template.len());
    // One entry per open `if`: whether this branch prints, and whether one did.
    let mut branches: Vec<(bool, bool)> = Vec::new();
    let mut rest = template;
    while let Some(at) = rest.find(['{', '[']) {
        let printing = branches.iter().all(|(now, _)| *now);
        if printing {
            out.push_str(&rest[..at]);
        }
        let close = if rest[at..].starts_with('{') {
            '}'
        } else {
            ']'
        };
        let inner = &rest[at + 1..];
        let end = matching(inner, close).ok_or("a placeholder has no end")?;
        let body = inner[..end].trim();
        rest = &inner[end + 1..];
        let (word, tail) = body
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .map_or((body, ""), |i| body.split_at(i));
        // Branches that don't print are still opened and closed, not read.
        let outside = |branches: &[(bool, bool)]| {
            let above = branches.len().saturating_sub(1);
            branches[..above].iter().all(|(now, _)| *now)
        };
        match word {
            "if" => {
                let yes = printing && evaluate(tail, names)?.truth()?;
                branches.push((yes, yes));
            }
            "elsif" | "else" => {
                let reads = outside(&branches);
                let last = branches.last_mut().ok_or("an `else` has no `if`")?;
                let yes = reads && !last.1 && (word == "else" || evaluate(tail, names)?.truth()?);
                *last = (yes, last.1 || yes);
            }
            "endif" => {
                branches.pop().ok_or("an `endif` has no `if`")?;
            }
            _ if printing => out.push_str(&evaluate(body, names)?.print()?),
            _ => {}
        }
    }
    if !branches.is_empty() {
        return Err("an `if` has no `endif`".into());
    }
    out.push_str(rest);
    Ok(out)
}

/// Where the bracket that closes this text is, skipping the ones opened inside.
fn matching(text: &str, close: char) -> Option<usize> {
    let mut depth = 0;
    for (i, c) in text.char_indices() {
        match c {
            '{' | '[' => depth += 1,
            '}' | ']' if depth > 0 => depth -= 1,
            c if c == close => return Some(i),
            _ => {}
        }
    }
    None
}

fn evaluate(text: &str, names: &Names) -> Result<Value, String> {
    let mut reader = Reader { rest: text, names };
    let value = reader.either()?;
    if reader.rest.trim().is_empty() {
        Ok(value)
    } else {
        Err(format!("`{}` can't be read", text.trim()))
    }
}

struct Reader<'a> {
    rest: &'a str,
    names: &'a Names,
}

impl Reader<'_> {
    fn take(&mut self, sign: &str) -> bool {
        self.rest = self.rest.trim_start();
        match self.rest.strip_prefix(sign) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    fn either(&mut self) -> Result<Value, String> {
        let mut left = self.both()?;
        while self.take("||") {
            let right = self.both()?;
            left = truth(left.truth()? || right.truth()?);
        }
        Ok(left)
    }

    fn both(&mut self) -> Result<Value, String> {
        let mut left = self.compared()?;
        while self.take("&&") {
            let right = self.compared()?;
            left = truth(left.truth()? && right.truth()?);
        }
        Ok(left)
    }

    fn compared(&mut self) -> Result<Value, String> {
        let left = self.sum()?;
        // Longer signs first, so `<=` isn't read as `<`.
        for sign in ["==", "!=", "<=", ">=", "<", ">"] {
            if !self.take(sign) {
                continue;
            }
            let right = self.sum()?;
            if let (Value::Text(a), Value::Text(b)) = (&left, &right) {
                return match sign {
                    "==" => Ok(truth(a == b)),
                    "!=" => Ok(truth(a != b)),
                    _ => Err("two texts can't be ordered".into()),
                };
            }
            let (a, b) = (left.number()?, right.number()?);
            return Ok(truth(match sign {
                "==" => a == b,
                "!=" => a != b,
                "<=" => a <= b,
                ">=" => a >= b,
                "<" => a < b,
                _ => a > b,
            }));
        }
        Ok(left)
    }

    fn sum(&mut self) -> Result<Value, String> {
        let mut left = self.product()?;
        loop {
            if self.take("+") {
                left = Value::Number(left.number()? + self.product()?.number()?);
            } else if self.take("-") {
                left = Value::Number(left.number()? - self.product()?.number()?);
            } else {
                return Ok(left);
            }
        }
    }

    fn product(&mut self) -> Result<Value, String> {
        let mut left = self.single()?;
        loop {
            if self.take("*") {
                left = Value::Number(left.number()? * self.single()?.number()?);
            } else if self.take("/") {
                let by = self.single()?.number()?;
                if by == 0.0 {
                    return Err("a division by zero".into());
                }
                left = Value::Number(left.number()? / by);
            } else {
                return Ok(left);
            }
        }
    }

    fn single(&mut self) -> Result<Value, String> {
        if self.take("(") {
            let value = self.either()?;
            return if self.take(")") {
                Ok(value)
            } else {
                Err("a bracket has no end".into())
            };
        }
        if self.take("-") {
            return Ok(Value::Number(-self.single()?.number()?));
        }
        if self.take("\"") {
            let end = self.rest.find('"').ok_or("a text has no end")?;
            let text = self.rest[..end].to_string();
            self.rest = &self.rest[end + 1..];
            return Ok(Value::Text(text));
        }
        let end = self
            .rest
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '.')
            .unwrap_or(self.rest.len());
        let (word, rest) = self.rest.split_at(end);
        self.rest = rest;
        if word.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
            let number = word.parse().map_err(|_| format!("`{word}` is no number"))?;
            return Ok(Value::Number(number));
        }
        if matches!(word, "min" | "max") && self.take("(") {
            let a = self.either()?.number()?;
            if !self.take(",") {
                return Err(format!("`{word}` needs two numbers"));
            }
            let b = self.either()?.number()?;
            if !self.take(")") {
                return Err("a bracket has no end".into());
            }
            return Ok(Value::Number(if word == "min" {
                a.min(b)
            } else {
                a.max(b)
            }));
        }
        let value = self.names.get(word)?;
        if !self.take("[") {
            return Ok(value);
        }
        let index = self.either()?.number()?;
        if !self.take("]") {
            return Err("a bracket has no end".into());
        }
        match &value {
            Value::List(list) => list
                .get(index as usize)
                .map(|n| Value::Number(*n))
                .ok_or_else(|| format!("`{word}` has no number {index}")),
            // Presets hold one value per extruder, and this job has one.
            _ if index == 0.0 => Ok(value),
            _ => Err(format!("`{word}` has no number {index}")),
        }
    }
}

fn truth(yes: bool) -> Value {
    Value::Number(f64::from(u8::from(yes)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::print3d::profiles::ProfileRegistry;

    const K2: &str = "Creality K2 Plus 0.4 nozzle";

    const PART: Part = Part {
        min: [165.0, 165.0, 0.0],
        max: [185.0, 185.0, 20.0],
        now_ms: 1_776_704_405_000,
    };

    fn k2(run: impl FnOnce(&Names)) {
        let catalog = ProfileRegistry::bundled().unwrap();
        let profiles = catalog
            .resolve(
                K2,
                Some("0.20mm Standard @Creality K2 Plus 0.4 nozzle"),
                &["Hyper PLA @K2 Plus-all"],
            )
            .unwrap();
        run(&Names::new(&Settings::new(&profiles).unwrap(), &PART));
    }

    #[test]
    fn placeholders_conditions_and_sums_are_filled_in() {
        k2(|names| {
            for (template, want) in [
                ("G28 ; no placeholder", "G28 ; no placeholder"),
                ("M104 S[first_layer_temperature]", "M104 S220"),
                (
                    "BED_TEMP=[bed_temperature_initial_layer_single]",
                    "BED_TEMP=50",
                ),
                (
                    "[year]-[month]-[day] [hour]:[minute]:[second]",
                    "2026-04-20 17:00:05",
                ),
                (
                    "X{first_layer_print_min[0]} Y{first_layer_print_max[1]}",
                    "X165 Y185",
                ),
                (
                    "{filament_max_volumetric_speed[initial_extruder]/0.3*60}",
                    "4600",
                ),
                ("Z{min(max_layer_z+2, printable_height)}", "Z22"),
                ("Z{ -(1 + 2) * 3 }", "Z-9"),
                ("{if max_layer_z < 50}a{else}b{endif}c", "ac"),
                ("{if max_layer_z > 50}a{else}b{endif}c", "bc"),
                ("{if 1 > 2}a{elsif 2 > 1}b{else}c{endif}", "b"),
                ("{if 1 > 2}{if 2 > 1}a{else}b{endif}{else}c{endif}", "c"),
                (r#"{if print_sequence == "by object"}a{endif}b"#, "b"),
                (r#"{if print_sequence == "by layer"}a{endif}b"#, "ab"),
                (
                    "{if (initial_extruder != current_extruder || layer_z > 5)}a{endif}",
                    "",
                ),
                ("{if layer_z < 5 && layer_num == 0}a{endif}", "a"),
            ] {
                assert_eq!(render(template, names).as_deref(), Ok(want), "{template}");
            }
        });
    }

    #[test]
    fn a_template_that_cant_be_worked_out_is_refused() {
        k2(|names| {
            for (template, why) in [
                ("G1 Z{no_such_name}", "`no_such_name` is unknown"),
                ("{if 1 > 0}a", "an `if` has no `endif`"),
                ("a{endif}", "an `endif` has no `if`"),
                ("a{else}", "an `else` has no `if`"),
                ("Z{1 + }", "`` is unknown"),
                ("Z{1 2}", "`1 2` can't be read"),
                ("Z{1/0}", "a division by zero"),
                ("Z{1", "a placeholder has no end"),
                ("{position[7]}", "`position` has no number 7"),
            ] {
                assert_eq!(render(template, names), Err(why.to_string()), "{template}");
            }
        });
    }

    /// PrusaSlicer and CuraEngine get these from here, so a printer whose
    /// G-code can't be filled in couldn't be sliced for at all.
    #[test]
    fn every_bundled_printer_and_filament_renders() {
        let catalog = ProfileRegistry::bundled().unwrap();
        let mut rendered = 0;
        for machine in catalog.machines() {
            let (process, filament) = catalog.starting_presets(machine);
            // Some printers name a starting preset the catalog doesn't have.
            let Some(process) = process.or_else(|| catalog.compatible_processes(machine).next())
            else {
                continue;
            };
            let process = Some(process);
            for filament in filament
                .into_iter()
                .chain(catalog.compatible_filaments(machine))
            {
                let profiles = catalog.resolve(machine, process, &[filament]).unwrap();
                let settings = Settings::new(&profiles)
                    .unwrap_or_else(|why| panic!("{machine}, {filament}: {why}"));
                let names = Names::new(&settings, &PART);
                for key in [
                    "machine_start_gcode",
                    "machine_end_gcode",
                    "filament_start_gcode",
                ] {
                    let Some(template) = settings.text(key) else {
                        continue;
                    };
                    let gcode = render(&template, &names)
                        .unwrap_or_else(|why| panic!("{machine}, {filament}, {key}: {why}"));
                    assert!(!gcode.contains(['{', '[']), "{machine}, {key}: {gcode}");
                    rendered += 1;
                }
            }
        }
        assert!(rendered > 2_000, "{rendered}");
    }

    #[test]
    fn support_between_islands_warns_and_clean_gcode_stays_quiet() {
        let fused = "\
;LAYER:0
;TYPE:Outer wall
G1 X10 Y10 E1
G1 X12 Y10 E1.1
;TYPE:Support
G1 X10.1 Y10 E1.2
G1 X10.2 Y10 E1.3
;LAYER:1
;TYPE:Outer wall
G1 X10 Y10 E2
;TYPE:Support
G1 X10.15 Y10 E2.1
";
        let warning = support_near_model_warning(fused).expect("fused support");
        assert!(warning.contains("layers 1"), "{warning}");
        assert!(warning.contains("fuse"), "{warning}");

        let clean = "\
;LAYER:0
;TYPE:Outer wall
G1 X0 Y0 E1
G1 X10 Y0 E1.1
;TYPE:Support
G1 X40 Y40 E1.2
G1 X41 Y40 E1.3
;LAYER:1
;TYPE:Outer wall
G1 X0 Y0 E2
;TYPE:Support
G1 X40 Y40 E2.1
";
        assert_eq!(support_near_model_warning(clean), None);
    }
}
