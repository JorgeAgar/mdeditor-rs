//! SVG production shared by the preview and the optional PDF tool.
pub use merman::svg::export::NativeFontContext;

pub fn native_font_context(faces: impl IntoIterator<Item = Vec<u8>>) -> Option<NativeFontContext> {
    NativeFontContext::from_font_bytes(faces, Default::default(), &merman::OperationControl::new())
        .ok()
}

pub fn math_svg(size: f64, tex: &str, [r, g, b]: [f32; 3]) -> Result<String, String> {
    use ratex_layout::{LayoutOptions, layout, to_display_list, validate_layout};
    use ratex_types::{Color, MathStyle};

    let ast = ratex_parser::parser::parse(tex).map_err(|e| format!("Math error: {e}"))?;
    let opts = LayoutOptions::default()
        .with_style(MathStyle::Display)
        .with_color(Color { r, g, b, a: 1.0 });
    let lbox = layout(&ast, &opts);
    validate_layout(&lbox).map_err(|e| format!("Math error: {e}"))?;
    let list = to_display_list(&lbox);
    Ok(ratex_svg::render_to_svg(
        &list,
        &ratex_svg::SvgOptions {
            font_size: size,
            padding: 2.0,
            stroke_width: 1.0,
            embed_glyphs: true,
            ..Default::default()
        },
    ))
}

pub fn mermaid_svg(
    source: &str,
    config: serde_json::Value,
    measure: Option<&NativeFontContext>,
) -> Result<String, String> {
    use merman::{
        Engine, MermaidConfig, OperationControl, RenderOutput, RenderRequest, Renderer, SvgRequest,
        svg::SvgPipeline,
    };

    let control = OperationControl::new();
    let mut request = SvgRequest {
        pipeline: Some(SvgPipeline::resvg_safe()),
        ..Default::default()
    };
    if let Some(measure) = measure {
        request.environment = request
            .environment
            .with_native_font_context(measure.for_operation(&control))
            .map_err(|e| e.to_string())?;
    }
    let config = MermaidConfig::from_value(config);
    let renderer = Renderer::new().with_engine(Engine::new().with_site_config(config));
    match renderer.render(RenderRequest::svg(source, control, request)) {
        Ok(RenderOutput::Svg(Some(svg))) => Ok(svg.svg().to_owned()),
        Ok(_) => Err("Not a Mermaid diagram".into()),
        Err(e) => Err(format!("Mermaid error: {e}")),
    }
}

pub fn mermaid_svg_with_titles(
    source: &str,
    mut config: serde_json::Value,
    measure: Option<&NativeFontContext>,
    background: &str,
) -> Result<String, String> {
    if let Some(obj) = config.as_object_mut() {
        obj.entry("flowchart").or_insert_with(
            || serde_json::json!({ "subGraphTitleMargin": { "top": 8, "bottom": 22 } }),
        );
    }
    mermaid_svg(source, config, measure).map(|svg| align_flowchart_titles(&svg, background))
}

/// Merman centers subgraph titles and paints edges over them. Its resvg
/// pipeline stores each measured label as an SVG referenced by a <use>.
/// Paint the title after its local edges, with a backing the size of the
/// label, so even a narrow group can have an incoming edge above a node.
pub fn align_flowchart_titles(svg: &str, background: &str) -> String {
    use roxmltree::{Document, Node};
    use std::collections::HashMap;
    if !svg.contains(r#"class="cluster-label""#) {
        return svg.to_owned();
    }
    let Ok(doc) = Document::parse(svg) else {
        return svg.to_owned();
    };
    if doc.root_element().attribute("class") != Some("flowchart") {
        return svg.to_owned();
    }
    let sizes: HashMap<_, _> = doc
        .descendants()
        .filter(|n| n.has_tag_name("svg"))
        .filter_map(|n| {
            let id = n.parent_element()?.attribute("id")?;
            Some((
                id,
                (
                    n.attribute("width")?.parse::<f64>().ok()?,
                    n.attribute("height")?.parse::<f64>().ok()?,
                ),
            ))
        })
        .collect();
    let title = |label: Node<'_, '_>| {
        let rect = label
            .prev_sibling_element()
            .filter(|n| n.has_tag_name("rect"))?;
        let left = rect.attribute("x")?.parse::<f64>().ok()?;
        let transform = label.attribute_node("transform")?;
        let (x, y) = transform
            .value()
            .strip_prefix("translate(")?
            .strip_suffix(')')?
            .split_once(',')?;
        let x = x.parse::<f64>().ok()?.min(left + 12.);
        let y = y.parse::<f64>().ok()?;
        let range = label.range();
        let mut group = svg[range.clone()].to_owned();
        let pos = transform.range_value();
        group.replace_range(
            pos.start - range.start..pos.end - range.start,
            &format!("translate({x},{y})"),
        );
        let edges = label
            .parent_element()?
            .parent_element()?
            .next_sibling_element()
            .filter(|n| n.attribute("class") == Some("edgePaths"));
        let size = label
            .descendants()
            .find_map(|n| sizes.get(n.attribute("href")?.strip_prefix('#')?));
        if let (Some(edges), Some((w, h))) = (edges, size) {
            // Merman emits custom cluster colors as inline CSS. Copy only the
            // fill so the title doesn't inherit the cluster border.
            let fill = rect
                .attribute("style")
                .into_iter()
                .flat_map(|style| style.split(';'))
                .rev()
                .find_map(|declaration| {
                    let (name, value) = declaration.split_once(':')?;
                    (name.trim() == "fill").then(|| value.trim_end_matches("!important").trim())
                })
                .or_else(|| rect.attribute("fill"))
                .map(|color| {
                    color
                        .replace('&', "&amp;")
                        .replace('"', "&quot;")
                        .replace('<', "&lt;")
                })
                .unwrap_or_else(|| background.to_owned());
            let backing =
                format!(r#"<rect x="{x}" y="{y}" width="{w}" height="{h}" fill="{fill}"/>"#);
            Some((range, edges.range().end, backing + &group))
        } else {
            Some((range.clone(), range.end, group))
        }
    };
    let mut edits = Vec::new();
    for (range, dest, group) in doc
        .descendants()
        .filter(|n| n.attribute("class") == Some("cluster-label"))
        .filter_map(title)
    {
        edits.push((range, String::new()));
        edits.push((dest..dest, group));
    }
    edits.sort_by_key(|(range, _)| range.start);
    let mut output = String::with_capacity(svg.len());
    let mut cursor = 0;
    for (range, replacement) in edits {
        output.push_str(&svg[cursor..range.start]);
        output.push_str(&replacement);
        cursor = range.end;
    }
    output.push_str(&svg[cursor..]);
    output
}
