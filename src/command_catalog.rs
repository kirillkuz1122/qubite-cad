//! Stable, transport-neutral CAD command descriptors.
//!
//! The catalog describes existing operations, not a second geometry engine.
//! Headless callers route into the existing CLI/MCP validation and authorization;
//! native users dispatch typed actions to existing dialogs and editors.

use std::{fmt, str::FromStr};

use serde::Serialize;
use serde_json::Value;

macro_rules! named_enum {
    ($(#[$attr:meta])* $name:ident { $($variant:ident => $wire:literal),+ $(,)? }) => {
        $(#[$attr])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
        pub enum $name {
            $(#[serde(rename = $wire)] $variant),+
        }

        impl $name {
            /// Stable nonlocalized wire spelling.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $wire),+ }
            }
        }
    };
}

named_enum! {
    /// Stable identifier independent of GUI labels and command transports.
    CommandId {
        SketchStart => "sketch.start",
        SolidBox => "solid.box",
        SolidCylinder => "solid.cylinder",
        SolidSphere => "solid.sphere",
        SolidCone => "solid.cone",
        SolidExtrude => "solid.extrude",
        SolidHole => "solid.hole",
        SolidFilletAll => "solid.fillet_all",
        SolidChamferAll => "solid.chamfer_all",
        SolidFilletEdges => "solid.fillet_edges",
        SolidChamferEdges => "solid.chamfer_edges",
        SolidCircularPattern => "solid.circular_pattern",
        InspectMeasure => "inspect.measure",
        InspectValidate => "inspect.validate",
        InspectPrintability => "inspect.printability",
        ExportStep => "export.step",
        ExportStl => "export.stl",
        ExportThreeMf => "export.3mf"
    }
}

named_enum! {
    /// Subset of existing part feature types exposed by this catalog.
    FeatureType {
        Box => "box", Cylinder => "cylinder", Sphere => "sphere", Cone => "cone",
        Extrude => "extrude", Hole => "hole", FilletAll => "fillet_all",
        ChamferAll => "chamfer_all", FilletEdges => "fillet_edges",
        ChamferEdges => "chamfer_edges", CircularPattern => "circular_pattern"
    }
}

named_enum! {
    /// Formats exported by the shared CAD engine.
    ExportFormat {
        Step => "step", Stl => "stl", ThreeMf => "3mf"
    }
}

impl fmt::Display for CommandId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A command ID unknown to this catalog version.
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
#[error("неизвестная команда «{0}»")]
pub struct UnknownCommand(pub String);

impl FromStr for CommandId {
    type Err = UnknownCommand;

    fn from_str(id: &str) -> Result<Self, Self::Err> {
        commands()
            .iter()
            .find(|cmd| cmd.id.as_str() == id)
            .map(|cmd| cmd.id)
            .ok_or_else(|| UnknownCommand(id.to_owned()))
    }
}

impl CommandId {
    /// Retrieve the descriptor for this typed ID.
    #[must_use]
    pub fn definition(self) -> &'static CommandDefinition {
        commands()
            .iter()
            .find(|cmd| cmd.id == self)
            .expect("catalog covers every command")
    }
}

/// Current native modeling context, without touching or rebuilding the document.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NativeContext {
    /// An editable 2D sketch session is active.
    pub sketch_active: bool,
    /// The current active 3D history is valid and produces a solid.
    pub has_solid: bool,
}

/// An existing native action. These values do not perform I/O.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeCommand {
    StartSketch,
    FinishSketch,
    BoxDialog,
    CylinderDialog,
    SphereDialog,
    ConeDialog,
    HoleDialog,
    CircularPatternDialog,
    Measure,
    FilletAll,
    ChamferAll,
    CheckPrint,
    ExportStepDialog,
    ExportStlDialog,
    Export3mfDialog,
}

impl NativeCommand {
    /// Coarse toolbar gating; input validity remains the handler's responsibility.
    #[must_use]
    pub const fn is_available(self, ctx: NativeContext) -> bool {
        match self {
            Self::StartSketch => !ctx.sketch_active,
            Self::FinishSketch => ctx.sketch_active,
            Self::BoxDialog | Self::CylinderDialog | Self::SphereDialog | Self::ConeDialog => {
                !ctx.sketch_active
            }
            _ => ctx.has_solid && !ctx.sketch_active,
        }
    }
}

/// Required headless model context before a caller supplies arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Selection {
    /// Interactive editor only; starts an empty 2D draft.
    None,
    /// An existing document. Non-additive modes still require a body.
    Document,
    /// A valid existing solid body, not a failed preview or empty history.
    Solid,
    /// A valid solid and explicit geometric edge selector.
    SolidAndEdges,
    /// A valid solid and an earlier source-feature index, starting at zero.
    SolidAndPreviousFeature,
}

/// Recognized value shape in the operation payload, excluding transport credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InputKind {
    Number,
    NumberOrExpression,
    Vec3OrExpressions,
    Boolean,
    Choice,
    ClosedProfile,
    EdgeSelector,
    FeatureIndex,
    Count,
    Destination,
}

/// Unit for input values that carry physical dimensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Unit {
    #[serde(rename = "mm")]
    Millimeter,
    #[serde(rename = "deg")]
    Degree,
    #[serde(rename = "g/cm3")]
    Density,
}

/// Canonical model/MCP field with guidance for constructing a command dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Input {
    pub key: &'static str,
    pub kind: InputKind,
    pub required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<Unit>,
    /// Valid choices when kind is Choice.
    #[serde(skip_serializing_if = "<[&str]>::is_empty")]
    pub choices: &'static [&'static str],
}

/// What an operation can change. Export invokes a destination confirmation outside the catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    EditorOnly,
    ModelEdit,
    ReadOnly,
    WritesExport,
}

/// CLI invocation through the standard parser, not a shell command string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct CliBinding {
    pub command: &'static [&'static str],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feature_type: Option<FeatureType>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<ExportFormat>,
}

/// Standard MCP tool invocation via the normal sandbox and revision checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct McpBinding {
    pub tool: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feature_type: Option<FeatureType>,
}

/// An immutable catalog entry. Missing bindings are intentionally unavailable.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct CommandDefinition {
    pub id: CommandId,
    pub title: &'static str,
    pub selection: Selection,
    pub effect: Effect,
    pub inputs: &'static [Input],
    pub native: Option<NativeCommand>,
    pub cli: Option<CliBinding>,
    pub mcp: Option<McpBinding>,
}

/// A client attempted to construct a feature payload for an incompatible command.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum FeatureBindingError {
    #[error("команда {0} не создаёт фичу")]
    NotAFeature(CommandId),
    #[error("поля фичи должны быть JSON-объектом")]
    NotAnObject,
    #[error("поле type должно совпадать с типом «{0}»")]
    TypeMismatch(&'static str),
}

impl CommandDefinition {
    /// Bind an existing feature command to its model JSON type. Does not
    /// normalize expressions, resolve edge selectors, or validate/mutate a part:
    /// pass the result to the usual transactional feature handler.
    ///
    /// # Errors
    /// Rejects non-feature operations, non-objects and a conflicting `type`.
    pub fn feature_payload(&self, mut fields: Value) -> Result<Value, FeatureBindingError> {
        let kind = self
            .cli
            .and_then(|route| route.feature_type)
            .ok_or(FeatureBindingError::NotAFeature(self.id))?
            .as_str();
        let obj = fields
            .as_object_mut()
            .ok_or(FeatureBindingError::NotAnObject)?;
        if let Some(value) = obj.get("type")
            && value.as_str() != Some(kind)
        {
            return Err(FeatureBindingError::TypeMismatch(kind));
        }
        obj.insert("type".to_owned(), Value::from(kind));
        Ok(fields)
    }
}

/// Same immutable response shape on CLI and MCP.
#[derive(Serialize)]
pub struct Catalog {
    pub schema_version: u32,
    pub length_unit: Unit,
    pub angle_unit: Unit,
    pub commands: &'static [CommandDefinition],
}

/// Stable MCP resource identifier. This URI is not an accessible file or network address.
pub const RESOURCE_URI: &str = "qubite://cad/command-catalog";

/// The complete v1 catalog or an explicitly selected catalog entry.
#[must_use]
pub fn catalog(id: Option<CommandId>) -> Catalog {
    Catalog {
        schema_version: 1,
        length_unit: Unit::Millimeter,
        angle_unit: Unit::Degree,
        commands: id.map_or_else(commands, |id| std::slice::from_ref(id.definition())),
    }
}

/// Catalog commands in UI grouping order; IDs and wire bindings are stable.
#[must_use]
pub const fn commands() -> &'static [CommandDefinition] {
    COMMANDS
}

use CommandId as Id;
use Effect as Change;
use FeatureType as Ty;
use InputKind as Kind;
use NativeCommand as Native;
use Selection as Needs;

const fn field(key: &'static str, kind: InputKind, required: bool, unit: Option<Unit>) -> Input {
    Input {
        key,
        kind,
        required,
        unit,
        choices: &[],
    }
}

const fn length(key: &'static str, required: bool) -> Input {
    field(
        key,
        Kind::NumberOrExpression,
        required,
        Some(Unit::Millimeter),
    )
}

const fn metric(key: &'static str) -> Input {
    field(key, Kind::Number, false, Some(Unit::Millimeter))
}

const fn choice(key: &'static str, choices: &'static [&'static str]) -> Input {
    Input {
        choices,
        ..field(key, Kind::Choice, false, None)
    }
}

const AT: Input = field("at", Kind::Vec3OrExpressions, false, Some(Unit::Millimeter));
const RADIUS: Input = length("radius", true);
const HEIGHT: Input = length("height", true);
const MODE: Input = choice("mode", &["add", "cut", "intersect"]);
const EDGES: Input = field("edges", Kind::EdgeSelector, true, None);
const DEST: Input = field("path", Kind::Destination, true, None);

const fn feature(
    id: CommandId,
    title: &'static str,
    selection: Selection,
    feature_type: FeatureType,
    native: Option<NativeCommand>,
    inputs: &'static [Input],
) -> CommandDefinition {
    CommandDefinition {
        id,
        title,
        selection,
        effect: Change::ModelEdit,
        inputs,
        native,
        cli: Some(CliBinding {
            command: &["feature", "add"],
            feature_type: Some(feature_type),
            format: None,
        }),
        mcp: Some(McpBinding {
            tool: "add_feature",
            feature_type: Some(feature_type),
        }),
    }
}

const fn inspect(
    id: CommandId,
    title: &'static str,
    selection: Selection,
    cli_command: &'static [&'static str],
    mcp_tool: Option<&'static str>,
    native: Option<NativeCommand>,
    inputs: &'static [Input],
) -> CommandDefinition {
    let mcp = match mcp_tool {
        Some(tool) => Some(McpBinding {
            tool,
            feature_type: None,
        }),
        None => None,
    };
    CommandDefinition {
        id,
        title,
        selection,
        effect: Change::ReadOnly,
        inputs,
        native,
        cli: Some(CliBinding {
            command: cli_command,
            feature_type: None,
            format: None,
        }),
        mcp,
    }
}

const fn export(
    id: CommandId,
    title: &'static str,
    format: ExportFormat,
    mcp_tool: &'static str,
    native: NativeCommand,
    inputs: &'static [Input],
) -> CommandDefinition {
    CommandDefinition {
        id,
        title,
        selection: Needs::Solid,
        effect: Change::WritesExport,
        inputs,
        native: Some(native),
        cli: Some(CliBinding {
            command: &["export"],
            feature_type: None,
            format: Some(format),
        }),
        mcp: Some(McpBinding {
            tool: mcp_tool,
            feature_type: None,
        }),
    }
}

const COMMANDS: &[CommandDefinition] = &[
    CommandDefinition {
        id: Id::SketchStart,
        title: "Создать эскиз",
        selection: Needs::None,
        effect: Change::EditorOnly,
        inputs: &[],
        native: Some(Native::StartSketch),
        cli: None,
        mcp: None,
    },
    feature(
        Id::SolidBox,
        "Блок",
        Needs::Document,
        Ty::Box,
        Some(Native::BoxDialog),
        &[
            field(
                "size",
                Kind::Vec3OrExpressions,
                true,
                Some(Unit::Millimeter),
            ),
            AT,
            MODE,
        ],
    ),
    feature(
        Id::SolidCylinder,
        "Цилиндр",
        Needs::Document,
        Ty::Cylinder,
        Some(Native::CylinderDialog),
        &[RADIUS, HEIGHT, AT, MODE],
    ),
    feature(
        Id::SolidSphere,
        "Сфера",
        Needs::Document,
        Ty::Sphere,
        Some(Native::SphereDialog),
        &[RADIUS, AT, MODE],
    ),
    feature(
        Id::SolidCone,
        "Конус",
        Needs::Document,
        Ty::Cone,
        Some(Native::ConeDialog),
        &[RADIUS, HEIGHT, AT, MODE],
    ),
    feature(
        Id::SolidExtrude,
        "Выдавливание",
        Needs::Document,
        Ty::Extrude,
        Some(Native::FinishSketch),
        &[
            field("profile", Kind::ClosedProfile, true, None),
            HEIGHT,
            field("symmetric", Kind::Boolean, false, None),
            choice("on_plane", &["xy", "xz", "yz"]),
            AT,
            MODE,
        ],
    ),
    feature(
        Id::SolidHole,
        "Отверстие",
        Needs::Solid,
        Ty::Hole,
        Some(Native::HoleDialog),
        &[RADIUS, length("depth", false), AT, MODE],
    ),
    feature(
        Id::SolidFilletAll,
        "Скруглить все рёбра",
        Needs::Solid,
        Ty::FilletAll,
        Some(Native::FilletAll),
        &[RADIUS],
    ),
    feature(
        Id::SolidChamferAll,
        "Фаска на всех рёбрах",
        Needs::Solid,
        Ty::ChamferAll,
        Some(Native::ChamferAll),
        &[length("distance", true)],
    ),
    feature(
        Id::SolidFilletEdges,
        "Скруглить выбранные рёбра",
        Needs::SolidAndEdges,
        Ty::FilletEdges,
        None,
        &[RADIUS, EDGES],
    ),
    feature(
        Id::SolidChamferEdges,
        "Фаска на выбранных рёбрах",
        Needs::SolidAndEdges,
        Ty::ChamferEdges,
        None,
        &[length("distance", true), EDGES],
    ),
    feature(
        Id::SolidCircularPattern,
        "Круговой массив",
        Needs::SolidAndPreviousFeature,
        Ty::CircularPattern,
        Some(Native::CircularPatternDialog),
        &[
            field("of", Kind::FeatureIndex, true, None),
            field("count", Kind::Count, false, None),
            choice("axis", &["x", "y", "z"]),
            AT,
            field(
                "angle_deg",
                Kind::NumberOrExpression,
                false,
                Some(Unit::Degree),
            ),
        ],
    ),
    inspect(
        Id::InspectMeasure,
        "Измерить деталь",
        Needs::Solid,
        &["measure"],
        Some("measure"),
        Some(Native::Measure),
        &[field(
            "density_g_cm3",
            Kind::Number,
            false,
            Some(Unit::Density),
        )],
    ),
    inspect(
        Id::InspectValidate,
        "Проверить геометрию",
        Needs::Document,
        &["validate"],
        Some("validate"),
        None,
        &[],
    ),
    inspect(
        Id::InspectPrintability,
        "Проверить сетку для печати",
        Needs::Solid,
        &["check-print"],
        None,
        Some(Native::CheckPrint),
        &[metric("tolerance_mm")],
    ),
    export(
        Id::ExportStep,
        "Экспорт STEP",
        ExportFormat::Step,
        "export_step",
        Native::ExportStepDialog,
        &[DEST],
    ),
    export(
        Id::ExportStl,
        "Экспорт STL",
        ExportFormat::Stl,
        "export_stl",
        Native::ExportStlDialog,
        &[DEST, length("tolerance_mm", false)],
    ),
    export(
        Id::ExportThreeMf,
        "Экспорт 3MF",
        ExportFormat::ThreeMf,
        "export_3mf",
        Native::Export3mfDialog,
        &[
            DEST,
            length("tolerance_mm", false),
            field("parts", Kind::Count, false, None),
            metric("spacing"),
            field("place_on_bed", Kind::Boolean, false, None),
        ],
    ),
];

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use serde_json::json;

    use super::*;

    #[test]
    fn stable_ids_and_bindings_are_consistent() {
        let mut ids = HashSet::new();
        for command in commands() {
            assert!(ids.insert(command.id.as_str()));
            assert_eq!(
                command.id.as_str().parse::<CommandId>().unwrap(),
                command.id
            );
            assert_eq!(
                serde_json::to_value(command.id).unwrap(),
                json!(command.id.as_str())
            );
            if let Some(kind) = command.cli.and_then(|binding| binding.feature_type) {
                assert_eq!(command.mcp.unwrap().feature_type, Some(kind));
                assert_eq!(
                    command.feature_payload(json!({})).unwrap()["type"],
                    kind.as_str()
                );
            }
        }
        assert!("Extrude".parse::<CommandId>().is_err());
    }

    #[test]
    fn typed_feature_binding_preserves_expressions_and_rejects_mismatches() {
        let cmd = Id::SolidBox.definition();
        assert_eq!(
            cmd.feature_payload(json!({ "size": ["width", 12, 3] }))
                .unwrap(),
            json!({ "type":"box", "size":["width",12,3] }),
        );
        assert_eq!(
            cmd.feature_payload(json!({ "type": "cylinder" }))
                .unwrap_err(),
            FeatureBindingError::TypeMismatch("box")
        );
        assert!(
            Id::ExportStl
                .definition()
                .feature_payload(json!({}))
                .is_err()
        );
    }

    #[test]
    fn native_commands_require_an_appropriate_editor_context() {
        let action = |id: CommandId| id.definition().native.unwrap();
        assert!(action(Id::SketchStart).is_available(NativeContext::default()));
        assert!(!action(Id::SolidExtrude).is_available(NativeContext::default()));
        assert!(action(Id::SolidExtrude).is_available(NativeContext {
            sketch_active: true,
            has_solid: false
        }));
        assert!(!action(Id::ExportStl).is_available(NativeContext {
            sketch_active: true,
            has_solid: true
        }));
    }
}
