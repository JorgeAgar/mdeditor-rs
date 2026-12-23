//! Characteristics required by the PDF renderer, independent of the UI palette.
use mdeditor_graphics::{math_svg, mermaid_svg};

#[test]
fn display_math_scales_with_two_point_padding_and_embeds_paths() {
    let render = |size| math_svg(size, r"\oiint x", [0.; 3]).unwrap();
    let small = render(16.);
    let large = render(32.);
    let width = |svg: &str| {
        svg.split_once("width=\"")
            .unwrap()
            .1
            .split('"')
            .next()
            .unwrap()
            .trim_end_matches("pt")
            .parse::<f64>()
            .unwrap()
    };
    // Doubling the em doubles the glyph width, leaving fixed padding on each edge.
    assert!(
        (2. * width(&small) - width(&large) - 4.).abs() < 0.05,
        "{}",
        small
    );
    assert!(!small.contains("<text"));
    assert!(small.contains("<path"));
    assert!(small.contains("stroke-width=\"1\""), "{small}");
}

#[test]
fn diagram_labels_use_svg_text_instead_of_html() {
    let svg = mermaid_svg(
        "flowchart TD\n A[First] --> B[Last]",
        serde_json::json!({}),
        None,
    )
    .unwrap();
    assert!(!svg.contains("<foreignObject"));
    assert!(svg.contains("<text"));
    assert!(svg.contains("First"));
}
