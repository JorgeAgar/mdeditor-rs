//! SVG production shared by the preview and the optional PDF tool.
pub use merman::{OperationControl, svg::export::NativeFontContext};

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
