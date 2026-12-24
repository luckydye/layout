//! Example documents shared by the playground, the convergence report and the tests.

use crate::constraint::{Axis::{self, *}, Constraint, NodeId, Relation::*, Rule, Strength::*, anchor};
use crate::document::*;
use crate::variables::{Property, Value, Variable};

pub const INK: [f32; 4] = [0.13, 0.12, 0.11, 1.0];
pub const MUTED: [f32; 4] = [0.43, 0.40, 0.37, 1.0];
pub const PAPER: [f32; 4] = [0.99, 0.985, 0.97, 1.0];
pub const LINE: [f32; 4] = [0.86, 0.84, 0.80, 1.0];
pub const RIGID: [f32; 4] = [0.20, 0.27, 0.38, 1.0];
pub const ELASTIC: [f32; 4] = [0.85, 0.40, 0.26, 1.0];
pub const FLUID: [f32; 4] = [0.34, 0.60, 0.55, 1.0];
pub const SAND: [f32; 4] = [0.93, 0.89, 0.81, 1.0];

pub fn scenes() -> Vec<(&'static str, Document)> {
    vec![
        ("Showcase", showcase()),
        ("Materials", materials()),
        ("Application", application()),
        ("Article", article()),
        ("Canvas", canvas()),
        ("Conflict", conflict()),
        ("Board of 1000 cards", board(1000)),
        ("Chain of 1000", chain(1000)),
        ("Nested 20 deep", nested(20)),
    ]
}

pub fn row(gap: f64, align: Align) -> Layout {
    Layout::Row { gap, justify: Justify::Start, align }
}

pub fn column(gap: f64) -> Layout {
    Layout::Column { gap, justify: Justify::Start, align: Align::Stretch }
}

pub fn panel(name: &str, layout: Layout, padding: f64) -> Element {
    Element { layout, padding: [padding; 4], ..Element::new(name) }
}

pub fn card(name: &str, layout: Layout, padding: f64) -> Element {
    let style = Style { fill: PAPER, border: LINE, border_width: 1.0, radius: 10.0, ..Style::NONE };
    Element { style, ..panel(name, layout, padding) }
}

pub fn block(name: &str, width: f64, height: f64, fill: [f32; 4]) -> Element {
    let style = Style { fill, radius: 8.0, ..Style::NONE };
    Element { size: [Extent::px(width), Extent::px(height)], style, ..Element::new(name) }
}

pub fn text(content: &str, size: f32, color: [f32; 4], role: Role) -> Element {
    let mut element = Element::new(content.split_whitespace().take(3).collect::<Vec<_>>().join(" ").as_str());
    element.text = Some(Text { content: content.into(), size, color });
    element.material.compliance = 1.0;
    element.semantics.role = role;
    element.semantics.label = content.into();
    element
}

/// Takes the space its siblings leave.
pub fn fluid(mut element: Element, axis: usize) -> Element {
    element.size[axis] = Extent::px(0.0).bounded(element.size[axis].min, element.size[axis].max);
    element.material.expansion = 1.0;
    element
}

pub fn window(document: &mut Document, name: &str, width: f64, height: f64, layout: Layout, padding: f64) -> NodeId {
    let mut root = card(name, layout, padding);
    root.size = [Extent::px(width), Extent::px(height)];
    root.style.shadow = 24.0;
    root.style.clip = true;
    document.add(None, root)
}

/// A colour from its hexadecimal code, with an opacity.
pub fn hex(code: u32, opacity: f32) -> [f32; 4] {
    let channel = |shift: u32| ((code >> shift) & 0xFF) as f32 / 255.0;
    [channel(16), channel(8), channel(0), opacity]
}

/// A hiking app at dusk. The view on the left is held together by constraints, the plan on the
/// right by nested rows, columns, a grid and a wrap.
pub fn showcase() -> Document {
    let (night, tile, cream, haze, amber) =
        (hex(0x1B2136, 1.0), hex(0x283050, 1.0), hex(0xFBF3E4, 1.0), hex(0xA9B0CC, 1.0), hex(0xFFC078, 1.0));
    let mut d = Document::default();
    let root = window(&mut d, "Ridge walk", 1160.0, 740.0, row(28.0, Align::Stretch), 20.0);
    d.element_mut(root).style = Style { fill: night, radius: 32.0, shadow: 40.0, clip: true, ..Style::NONE };

    let require = |d: &mut Document, rule| d.constraints.push(Constraint { rule, strength: Required });
    let place = |d: &mut Document, a, b, offset, relation| require(d, Rule::Place { a, b, offset, relation });
    let scale = |d: &mut Document, a, b, ratio| {
        require(d, Rule::Proportion { a, b, ratio, offset: 0.0, relation: Equal });
    };
    // Goes wherever its constraints put it.
    let loose = |mut element: Element| {
        element.material.stiffness = 0.0;
        element
    };
    let disc = |name: &str, fill| {
        let style = Style { fill, radius: 2000.0, ..Style::NONE };
        loose(Element { size: [Extent::ANY; 2], style, ..Element::new(name) })
    };

    let mut view = panel("View", Layout::Free, 18.0);
    view.size[0] = Extent::CONTENT.bounded(380.0, f64::INFINITY);
    view.material.expansion = 1.6;
    view.style = Style { fill: hex(0x4A5590, 1.0), radius: 20.0, clip: true, ..Style::NONE };
    view.semantics.role = Role::Image;
    view.semantics.description = "The sun sets behind three ridges".into();
    let view = d.add(Some(root), view);

    // Every glow is centred on the sun, so they follow when it is dragged.
    let glows: Vec<NodeId> = [(1.7, 0.16), (1.25, 0.18), (0.85, 0.22), (0.52, 0.28)]
        .into_iter()
        .map(|(ratio, opacity)| {
            let glow = d.add(Some(view), disc("Glow", hex(0xFF9A6B, opacity)));
            scale(&mut d, (glow, X), (view, X), ratio);
            scale(&mut d, (glow, Y), (glow, X), 1.0);
            glow
        })
        .collect();
    let mut sun = block("Sun", 132.0, 132.0, hex(0xFFE0A3, 1.0));
    sun.style.radius = 66.0;
    sun.position = [356.0, 222.0];
    let sun = d.add(Some(view), sun);
    for glow in glows {
        for axis in Axis::BOTH {
            place(&mut d, anchor(glow, axis, 0.5), anchor(sun, axis, 0.5), 0.0, Equal);
        }
    }

    // Ridges are circles that grow with the view. Their tops keep a distance to its lower edge.
    for (name, width, centre, height, fill) in [
        ("Far ridge", 1.9, 0.85, 330.0, hex(0x8A5F88, 1.0)),
        ("Middle ridge", 1.7, 0.12, 270.0, hex(0x56487B, 1.0)),
        ("Near ridge", 2.4, 0.75, 175.0, hex(0x2C2D56, 1.0)),
    ] {
        let ridge = d.add(Some(view), disc(name, fill));
        scale(&mut d, (ridge, X), (view, X), width);
        scale(&mut d, (ridge, Y), (ridge, X), 1.0);
        place(&mut d, anchor(ridge, X, 0.5), anchor(view, X, centre), 0.0, Equal);
        place(&mut d, anchor(ridge, Y, 0.0), anchor(view, Y, 1.0), -height, Equal);
    }

    // Clouds may be dragged anywhere in the view and make room for each other.
    let clouds: Vec<NodeId> = [(170.0, 48.0, 250.0, 196.0), (128.0, 40.0, 452.0, 262.0), (104.0, 34.0, 70.0, 268.0)]
        .into_iter()
        .map(|(width, height, x, y)| {
            let mut cloud = block("Cloud", width, height, hex(0xFFFFFF, 0.24));
            cloud.style = Style { radius: height as f32 / 2.0, blur: 9.0, ..cloud.style };
            cloud.position = [x, y];
            cloud.material.stiffness = 0.4;
            d.add(Some(view), cloud)
        })
        .collect();
    for (i, cloud) in clouds.iter().enumerate() {
        for other in &clouds[i + 1..] {
            require(&mut d, Rule::Separate { a: *cloud, b: *other, gap: 12.0 });
        }
        for axis in Axis::BOTH {
            place(&mut d, anchor(*cloud, axis, 0.0), anchor(view, axis, 0.0), 16.0, AtLeast);
            place(&mut d, anchor(*cloud, axis, 1.0), anchor(view, axis, 1.0), -16.0, AtMost);
        }
    }

    let title = Element { position: [28.0, 26.0], ..panel("Title", column(2.0), 0.0) };
    let title = d.add(Some(view), title);
    d.add(Some(title), text("Evening on the ridge", 38.0, cream, Role::Heading));
    d.add(Some(title), text("Long Saddle to Kestrel Hut", 16.0, cream, Role::Paragraph));

    // Glass over the ridges, held at the lower edge of the view.
    let mut forecast = card("Forecast", column(14.0), 18.0);
    forecast.hold = [Hold::Stretch([0.0; 2]), Hold::End(0.0)];
    forecast.style =
        Style { fill: hex(0xFFFFFF, 0.14), border: hex(0xFFFFFF, 0.28), radius: 20.0, blur: 16.0, shadow: 18.0, ..forecast.style };
    let forecast = d.add(Some(view), forecast);
    let spread = Layout::Row { gap: 12.0, justify: Justify::SpaceBetween, align: Align::Center };
    let heading = d.add(Some(forecast), panel("Forecast heading", spread.clone(), 0.0));
    d.add(Some(heading), text("Clear until midnight", 16.0, cream, Role::Heading));
    d.add(Some(heading), text("Light wind from the west", 13.0, cream, Role::Paragraph));
    let hours = d.add(Some(forecast), panel("Hours", row(6.0, Align::Stretch), 0.0));
    for (i, (hour, degrees)) in [("18", 14), ("19", 13), ("20", 11), ("21", 9), ("22", 8), ("23", 7)].into_iter().enumerate() {
        let layout = Layout::Column { gap: 2.0, justify: Justify::Start, align: Align::Center };
        let mut entry = panel(&format!("{hour}:00"), layout, 8.0);
        entry.material.expansion = 1.0;
        entry.style.radius = 12.0;
        // The hour the walk ends.
        entry.style.fill = hex(0xFFFFFF, if i == 2 { 0.2 } else { 0.0 });
        let entry = d.add(Some(hours), entry);
        d.add(Some(entry), text(&format!("{hour}:00"), 12.0, cream, Role::Paragraph));
        d.add(Some(entry), text(&format!("{degrees}°"), 20.0, cream, Role::Paragraph));
    }

    let mut plan = panel("Plan", column(18.0), 8.0);
    plan.size[0] = Extent::CONTENT.bounded(300.0, f64::INFINITY);
    plan.material.expansion = 1.0;
    let plan = d.add(Some(root), plan);
    let intro = d.add(Some(plan), panel("Introduction", column(6.0), 0.0));
    d.add(Some(intro), text("Tonight's walk", 26.0, cream, Role::Heading));
    d.add(Some(intro), text("Climb through the larches, then follow the open ridge west with the sun ahead of you.", 14.0, haze, Role::Paragraph));

    let facts = Layout::Grid { columns: vec![Track::Fr(1.0); 2], rows: vec![], gap: 10.0 };
    let facts = d.add(Some(plan), panel("Facts", facts, 0.0));
    for (label, value) in [("Distance", "8.4 km"), ("Climb", "420 m"), ("Time", "2 h 40"), ("Highest point", "1,130 m")] {
        let mut fact = panel(label, column(2.0), 14.0);
        fact.style = Style { fill: tile, radius: 14.0, ..Style::NONE };
        let fact = d.add(Some(facts), fact);
        d.add(Some(fact), text(label, 12.0, haze, Role::Paragraph));
        d.add(Some(fact), text(value, 21.0, cream, Role::Paragraph));
    }

    let mut profile = panel("Profile", column(12.0), 16.0);
    profile.material.expansion = 1.0;
    profile.size[1].min = 110.0;
    profile.style = Style { fill: tile, radius: 14.0, ..Style::NONE };
    let profile = d.add(Some(plan), profile);
    let heading = d.add(Some(profile), panel("Profile heading", spread, 0.0));
    d.add(Some(heading), text("Elevation", 14.0, cream, Role::Heading));
    d.add(Some(heading), text("Best view at 6 km", 12.0, amber, Role::Paragraph));
    let mut bars = panel("Bars", row(4.0, Align::End), 0.0);
    bars.material.expansion = 1.0;
    bars.semantics.role = Role::Image;
    bars.semantics.description = "Rises steadily, peaks at 6 km and falls to the hut".into();
    let bars = d.add(Some(profile), bars);
    let heights = [0.18, 0.22, 0.3, 0.36, 0.48, 0.55, 0.62, 0.74, 0.8, 0.9, 1.0, 0.92, 0.78, 0.6, 0.52];
    for (i, height) in heights.into_iter().enumerate() {
        let fill = if height == 1.0 { amber } else { hex(0x6C78B0, 1.0) };
        let mut bar = block(&format!("Kilometre {:.1}", i as f64 * 0.6), 0.0, 0.0, fill);
        bar.size = [Extent::CONTENT, Extent::ANY];
        bar.material.expansion = 1.0;
        bar.style.radius = 4.0;
        let bar = d.add(Some(bars), bar);
        scale(&mut d, (bar, Y), (bars, Y), height);
    }

    let tags = d.add(Some(plan), panel("Tags", Layout::Wrap { gap: 7.0 }, 0.0));
    for name in ["Dogs welcome", "Spring water", "Open ridge", "Hut at the end", "Bring a lamp"] {
        let mut tag = panel(name, row(0.0, Align::Center), 6.0);
        (tag.padding[0], tag.padding[2]) = (11.0, 11.0);
        tag.style = Style { border: hex(0xA9B0CC, 0.45), border_width: 1.0, radius: 15.0, ..Style::NONE };
        let tag = d.add(Some(tags), tag);
        d.add(Some(tag), text(name, 12.0, haze, Role::Paragraph));
    }

    let actions = d.add(Some(plan), panel("Actions", row(10.0, Align::Stretch), 0.0));
    for (name, fraction, fill, ink) in [("Start walking", 2.0, amber, night), ("Share", 1.0, tile, cream)] {
        let layout = Layout::Column { gap: 0.0, justify: Justify::Center, align: Align::Center };
        let mut button = panel(name, layout, 13.0);
        button.material.expansion = fraction;
        button.style = Style { fill, radius: 14.0, ..Style::NONE };
        button.semantics.role = Role::Button;
        button.semantics.focusable = true;
        let button = d.add(Some(actions), button);
        d.add(Some(button), text(name, 15.0, ink, Role::Paragraph));
    }
    let distances = [&Property::PADDING[..], &[Property::Gap]].concat();
    let variables = [
        ("Night", Value::Color(night), &Property::COLORS[..]),
        ("Tile", Value::Color(tile), &Property::COLORS[..]),
        ("Cream", Value::Color(cream), &Property::COLORS[..]),
        ("Haze", Value::Color(haze), &Property::COLORS[..]),
        ("Amber", Value::Color(amber), &Property::COLORS[..]),
        ("Space", Value::Distance(18.0), &distances),
        ("Small space", Value::Distance(10.0), &distances),
        ("Corners", Value::Distance(14.0), &[Property::Radius]),
    ];
    for (name, value, properties) in variables {
        let variable = d.add_variable(Variable { name: name.into(), value });
        for id in d.subtree(root) {
            for property in properties {
                if d.element(id).property(*property) == Some(value) {
                    d.element_mut(id).links.insert(*property, variable);
                }
            }
        }
    }
    d
}

pub fn materials() -> Document {
    let mut d = Document::default();
    let root = window(&mut d, "Container", 760.0, 260.0, row(16.0, Align::Stretch), 20.0);
    for (name, width, material, fill) in [
        ("Rigid", Extent::px(230.0), Material::RIGID, RIGID),
        ("Elastic", Extent::CONTENT.bounded(100.0, 330.0), Material { expansion: 1.0, ..Material::ELASTIC }, ELASTIC),
        ("Fluid", Extent::CONTENT, Material { expansion: 2.0, ..Material::FLUID }, FLUID),
    ] {
        let mut element = block(name, 0.0, 0.0, fill);
        element.size = [width, Extent::CONTENT];
        element.material = material;
        element.layout = Layout::Column { gap: 0.0, justify: Justify::Center, align: Align::Center };
        let id = d.add(Some(root), element);
        d.add(Some(id), text(name, 18.0, PAPER, Role::Heading));
    }
    d
}

pub fn application() -> Document {
    let mut d = Document::default();
    let root = window(&mut d, "Workspace", 1080.0, 700.0, row(0.0, Align::Stretch), 0.0);

    let mut side = panel("Sidebar", column(6.0), 18.0);
    side.size[0] = Extent::px(210.0);
    side.style.fill = SAND;
    side.semantics.role = Role::Navigation;
    let side = d.add(Some(root), side);
    d.add(Some(side), text("Orchard", 22.0, INK, Role::Heading));
    for (i, name) in ["Overview", "Harvest", "Growers", "Deliveries"].into_iter().enumerate() {
        let mut item = panel(name, row(0.0, Align::Center), 9.0);
        item.style.radius = 7.0;
        item.style.fill = if i == 0 { PAPER } else { Style::NONE.fill };
        item.semantics.role = Role::Button;
        item.semantics.focusable = true;
        let item = d.add(Some(side), item);
        d.add(Some(item), text(name, 14.0, INK, Role::Paragraph));
    }

    let main = d.add(Some(root), fluid(panel("Main", column(18.0), 24.0), 0));
    let bar = Layout::Row { gap: 12.0, justify: Justify::SpaceBetween, align: Align::Center };
    let bar = d.add(Some(main), panel("Toolbar", bar, 0.0));
    d.add(Some(bar), text("Overview", 28.0, INK, Role::Heading));
    let mut button = panel("New delivery", row(0.0, Align::Center), 10.0);
    button.style = Style { fill: ELASTIC, radius: 8.0, ..Style::NONE };
    button.semantics.role = Role::Button;
    button.semantics.focusable = true;
    let button = d.add(Some(bar), button);
    d.add(Some(button), text("New delivery", 14.0, PAPER, Role::Paragraph));

    let columns = vec![Track::Fr(1.0), Track::Fr(1.0), Track::Fr(1.0)];
    let grid = Layout::Grid { columns, rows: vec![Track::Content, Track::Fr(1.0)], gap: 16.0 };
    let grid = d.add(Some(main), fluid(panel("Dashboard", grid, 0.0), 1));
    for (label, value) in [("Picked today", "4,210 kg"), ("In cold storage", "18 t"), ("Open orders", "36")] {
        let tile = d.add(Some(grid), card(label, column(4.0), 16.0));
        d.add(Some(tile), text(label, 13.0, MUTED, Role::Paragraph));
        d.add(Some(tile), text(value, 26.0, INK, Role::Paragraph));
    }
    let mut chart = card("Harvest per day", column(14.0), 16.0);
    chart.cell = Some(Cell { column: 0, row: 1, column_span: 2, row_span: 1 });
    let chart = d.add(Some(grid), chart);
    d.add(Some(chart), text("Harvest per day", 15.0, INK, Role::Heading));
    let bars = fluid(panel("Bars", row(10.0, Align::End), 0.0), 1);
    let bars = d.add(Some(chart), bars);
    for (i, share) in [0.45, 0.62, 0.5, 0.78, 0.7, 0.94, 0.58].into_iter().enumerate() {
        let mut bar = fluid(block(&format!("Day {}", i + 1), 0.0, 0.0, FLUID), 0);
        bar.style.radius = 4.0;
        bar.size[1] = Extent::ANY;
        let bar = d.add(Some(bars), bar);
        let rule = Rule::Proportion { a: (bar, Y), b: (bars, Y), ratio: share, offset: 0.0, relation: Equal };
        d.constraints.push(Constraint { rule, strength: Required });
    }
    let mut notes = card("Notes", column(10.0), 16.0);
    notes.cell = Some(Cell { column: 2, row: 1, column_span: 1, row_span: 1 });
    let notes = d.add(Some(grid), notes);
    d.add(Some(notes), text("Varieties", 15.0, INK, Role::Heading));
    let tags = d.add(Some(notes), panel("Tags", Layout::Wrap { gap: 6.0 }, 0.0));
    for name in ["Boskoop", "Elstar", "Topaz", "Gala", "Cox", "Braeburn", "Jonagold"] {
        let mut tag = panel(name, row(0.0, Align::Center), 7.0);
        tag.style = Style { fill: SAND, radius: 12.0, ..Style::NONE };
        let tag = d.add(Some(tags), tag);
        d.add(Some(tag), text(name, 12.0, INK, Role::Paragraph));
    }
    d.add(
        Some(notes),
        text("Rain is expected on Thursday. Move the Elstar pick forward if the crew is free.", 13.0, MUTED, Role::Paragraph),
    );
    d
}

pub fn article() -> Document {
    let mut d = Document::default();
    let mut page = card("Page", column(18.0), 48.0);
    page.size[0] = Extent::px(640.0).bounded(260.0, 1200.0);
    page.style.shadow = 24.0;
    let page = d.add(None, page);
    d.add(Some(page), text("Why bridges hum", 40.0, INK, Role::Heading));
    d.add(Some(page), text("Every long structure has a note it would rather play.", 20.0, MUTED, Role::Paragraph));
    d.add(Some(page), text("Wind passing a cable sheds small vortices, first on one side and then on the other. Each one tugs the cable sideways. When the tugging matches the rhythm at which the cable already likes to swing, a barely visible motion grows into one you can hear from the shore.", 16.0, INK, Role::Paragraph));
    let split = d.add(Some(page), panel("Figure and caption", row(20.0, Align::Center), 0.0));
    let mut figure = block("Figure", 220.0, 0.0, FLUID);
    figure.size = [Extent::px(220.0).bounded(120.0, 220.0), Extent::ANY];
    figure.material.compliance = 0.5;
    figure.semantics.role = Role::Image;
    let figure = d.add(Some(split), figure);
    let rule = Rule::Proportion { a: (figure, Y), b: (figure, X), ratio: 0.625, offset: 0.0, relation: Equal };
    d.constraints.push(Constraint { rule, strength: Required });
    d.add(Some(split), fluid(text("The image keeps its aspect ratio while the caption takes the remaining width and wraps.", 14.0, MUTED, Role::Paragraph), 0));
    d.add(Some(page), text("Engineers break the rhythm rather than resist it. Dampers near the anchorage turn motion into heat, and thin spiral ribs stop the vortices from lining up. The cable still moves, only never in step.", 16.0, INK, Role::Paragraph));
    d
}

pub fn canvas() -> Document {
    let mut d = Document::default();
    let mut frame = card("Frame A", Layout::Free, 0.0);
    frame.size = [Extent::px(420.0), Extent::px(360.0)];
    let a = d.add(None, frame.clone());
    let b = d.add(None, Element { name: "Frame B".into(), position: [520.0, 60.0], ..frame });
    let at = |element: Element, x: f64, y: f64| Element { position: [x, y], ..element };

    let hero = d.add(Some(a), at(block("Hero", 180.0, 120.0, RIGID), 40.0, 50.0));
    let partner = d.add(Some(b), at(block("Partner", 160.0, 90.0, ELASTIC), 50.0, 20.0));
    // These two have different parents and still share a centre line.
    let rule = Rule::Place { a: anchor(partner, Y, 0.5), b: anchor(hero, Y, 0.5), offset: 0.0, relation: Equal };
    d.constraints.push(Constraint { rule, strength: Required });

    let mut pile = vec![];
    for i in 0..5 {
        let size = 56.0 + 9.0 * (i % 3) as f64;
        let mut chip = block(&format!("Chip {}", i + 1), size, size, [FLUID, SAND, ELASTIC][i % 3]);
        chip.material.stiffness = 0.4;
        pile.push(d.add(Some(a), at(chip, 60.0 + 48.0 * i as f64, 215.0 + 22.0 * (i % 2) as f64)));
    }
    for (i, first) in pile.iter().enumerate() {
        for second in &pile[i + 1..] {
            let rule = Rule::Separate { a: *first, b: *second, gap: 8.0 };
            d.constraints.push(Constraint { rule, strength: Required });
        }
        for axis in [X, Y] {
            for (at, relation, inset) in [(0.0, AtLeast, 12.0), (1.0, AtMost, -12.0)] {
                let rule = Rule::Place { a: anchor(*first, axis, at), b: anchor(a, axis, at), offset: inset, relation };
                d.constraints.push(Constraint { rule, strength: Required });
            }
        }
    }

    let mut nested = card("Structured inside freeform", column(8.0), 16.0);
    nested.position = [50.0, 180.0];
    nested.size[0] = Extent::px(300.0);
    let nested = d.add(Some(b), nested);
    d.add(Some(nested), text("A column on a canvas", 16.0, INK, Role::Heading));
    d.add(Some(nested), text("Structured and freeform layouts are the same constraints, so they nest in any order.", 13.0, MUTED, Role::Paragraph));
    d
}

/// Three rigid blocks that cannot fit between two pinned walls.
pub fn conflict() -> Document {
    let mut d = Document::default();
    let root = window(&mut d, "Too small", 420.0, 200.0, Layout::Free, 0.0);
    let mut previous = None;
    for i in 0..3 {
        let mut element = block(&format!("Block {}", i + 1), 180.0, 100.0, [RIGID, ELASTIC, FLUID][i]);
        element.position = [140.0 * i as f64, 50.0];
        element.material.stiffness = 0.01;
        let id = d.add(Some(root), element);
        let (target, at, offset) = match previous {
            None => (root, 0.0, 10.0),
            Some(previous) => (previous, 1.0, 10.0),
        };
        let rule = Rule::Place { a: anchor(id, X, 0.0), b: anchor(target, X, at), offset, relation: Equal };
        d.constraints.push(Constraint { rule, strength: Required });
        previous = Some(id);
    }
    let last = previous.expect("three blocks");
    let rule = Rule::Place { a: anchor(last, X, 1.0), b: anchor(root, X, 1.0), offset: -10.0, relation: Equal };
    d.constraints.push(Constraint { rule, strength: Required });
    d
}

/// One long dependency chain, squeezed so that many minimum sizes become active.
pub fn chain(count: usize) -> Document {
    let mut d = Document::default();
    let root = window(&mut d, "Chain", count as f64 * 12.0, 120.0, row(2.0, Align::Stretch), 10.0);
    for i in 0..count {
        let mut element = block(&format!("Link {i}"), 0.0, 0.0, [RIGID, ELASTIC, FLUID][i % 3]);
        let width = 10.0 + (i * 7 % 11) as f64;
        element.size = [Extent::px(width).bounded(4.0 + (i * 5 % 7) as f64, 60.0), Extent::CONTENT];
        element.style.radius = 2.0;
        element.material.compliance = [0.1, 1.0, 2.0][i % 3];
        element.material.expansion = [0.1, 0.5, 1.0][i % 3];
        d.add(Some(root), element);
    }
    d
}

/// Many independent cards on an infinite canvas, seven elements each.
pub fn board(cards: usize) -> Document {
    let mut d = Document::default();
    let columns = (cards as f64).sqrt().ceil() as usize;
    for i in 0..cards {
        let mut frame = card(&format!("Card {i}"), column(8.0), 14.0);
        frame.position = [(i % columns) as f64 * 300.0, (i / columns) as f64 * 260.0];
        frame.size[0] = Extent::px(220.0 + (i * 13 % 50) as f64);
        let frame = d.add(None, frame);
        d.add(Some(frame), text("Card heading", 16.0, INK, Role::Heading));
        d.add(Some(frame), text("A short description that wraps onto a few lines.", 12.0, MUTED, Role::Paragraph));
        let parts = d.add(Some(frame), panel("Parts", row(6.0, Align::Stretch), 0.0));
        for (width, material, fill) in
            [(40.0, Material::RIGID, RIGID), (50.0, Material::ELASTIC, ELASTIC), (30.0, Material::FLUID, FLUID)]
        {
            let mut part = block("Part", width, 40.0, fill);
            part.material = material;
            d.add(Some(parts), part);
        }
    }
    d
}

pub fn nested(depth: usize) -> Document {
    let mut d = Document::default();
    let mut parent = window(&mut d, "Level 0", 1200.0, 900.0, row(6.0, Align::Stretch), 8.0);
    for level in 1..=depth {
        let tint = 0.98 - 0.02 * level as f32;
        let mut side = fluid(block("Side", 0.0, 0.0, [ELASTIC, FLUID][level % 2]), (level + 1) % 2);
        side.size[level % 2] = Extent::CONTENT;
        side.size[(level + 1) % 2].min = 8.0;
        side.material.expansion = 0.15;
        d.add(Some(parent), side);
        let layout = if level % 2 == 0 { row(6.0, Align::Stretch) } else { column(6.0) };
        let mut next = fluid(card(&format!("Level {level}"), layout, 6.0), (level + 1) % 2);
        next.style.fill = [tint, tint * 0.98, tint * 0.95, 1.0];
        parent = d.add(Some(parent), next);
    }
    d
}
