use lianli_shared::media::SensorSourceConfig;
use lianli_shared::template::{LcdTemplate, TemplateBackground};
use std::collections::HashSet;
use std::path::Path;

fn builtin_templates() -> Vec<LcdTemplate> {
    let directory =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/constants/builtin-templates");
    let mut templates = Vec::new();
    for entry in std::fs::read_dir(&directory).unwrap() {
        let path = entry.unwrap().path();
        let json = std::fs::read_to_string(&path).unwrap();
        let template: LcdTemplate = serde_json::from_str(&json)
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        assert_eq!(
            path.file_stem().and_then(|stem| stem.to_str()),
            Some(template.id.as_str()),
            "the app finds each template by a file named after its id"
        );
        templates.push(template);
    }
    assert!(!templates.is_empty());
    templates
}

#[test]
fn builtin_templates_match_the_daemon_schema_and_ship_without_files() {
    let mut names = HashSet::new();
    for mut template in builtin_templates() {
        template.validate().unwrap();
        assert!(names.insert(template.name.clone()), "{}", template.name);
        assert!(
            matches!(template.background, TemplateBackground::Color { .. }),
            "{} needs a background file",
            template.id
        );
        for widget in &mut template.widgets {
            assert!(
                widget.kind.asset_path_mut().is_none(),
                "{} widget {} needs a file",
                template.id,
                widget.id
            );
        }
    }
}

#[test]
fn builtin_sensor_widgets_are_not_tied_to_one_machine() {
    for template in builtin_templates() {
        for widget in &template.widgets {
            let Some(source) = widget.kind.source_config() else {
                continue;
            };
            let portable = widget.sensor_category.is_some()
                || match source {
                    SensorSourceConfig::Constant { .. } => true,
                    SensorSourceConfig::AioPump { device_id } => device_id.is_empty(),
                    _ => false,
                };
            assert!(portable, "{} widget {}", template.id, widget.id);
        }
    }
}
