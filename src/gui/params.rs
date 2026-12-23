//! Редактор параметров: типы UI-редакторов (диалоги, панели, редактор фич)
//! и методы `QcApp` для изменения параметров детали.

use super::*;

/// Окно-диалог или информационное окно поверх основного интерфейса.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dialog {
    None,
    Open,
    SaveAs,
    OverwriteSaveAs,
    ExportStep,
    ExportStl,
    Export3mf,
    Hotkeys,
    About,
    CheckPrint,
    HoleWizard,
    ImportStep,
    Params,
    /// Окно «Плита»: несколько деталей на столе, автораскладка, экспорт 3MF.
    Plate,
    /// Окно «Шаблоны печати»: карточки шаблонов с параметрами.
    Templates,
}

/// Отложенное действие окна «Параметры».
pub(crate) enum ParamsPending {
    /// Изменить существующий параметр.
    Set(String, String),
    /// Добавить новый параметр.
    Add(String, String),
    /// Удалить параметр.
    Remove(String),
}

/// Действие кнопки панели/меню/тулбара/диалога. Выполняется после построения
/// виджетов, чтобы не держать заём на `self` во время их отрисовки.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PanelAction {
    None,
    Load,
    SubmitSaveAs,
    ConfirmOverwriteSaveAs,
    SaveDefault,
    Reload,
    ResetCamera,
    Apply,
    ResetDraft,
    ExportStep,
    ExportStl,
    Export3mf,
    Slice,
    Undo,
    Redo,
    DeleteSelected,
    RequestDeleteSelected,
    NewEmpty,
    NewAssembly,
    OpenPalette,
    BeginOperation(StudioOperation),
    PreviewOperation,
    ApplyOperation,
    CancelOperation,
    ShowMeasure,
    ToggleSection,
    SetSketchTool(SketchTool),
    OpenDialog,
    SaveAsDialog,
    ExportStepDialog,
    ExportStlDialog,
    Export3mfDialog,
    HotkeysDialog,
    AboutDialog,
    CheckPrint,
    SetView(ViewPreset),
    OpenExample(&'static str),
    /// Открыть конкретный файл из списка недавних.
    OpenRecent(usize),
    /// Открыть мастер отверстий под стандартный крепёж.
    HoleWizardDialog,
    /// Создать отверстие по параметрам мастера.
    CreateHole,
    /// Открыть окно «Параметры».
    ParamsDialog,
    /// Открыть окно «Плита» (несколько деталей на столе).
    PlateDialog,
    /// Открыть окно «Шаблоны печати» (карточки шаблонов с параметрами).
    TemplatesDialog,
    /// Открыть диалог импорта STEP.
    ImportStepDialog,
    /// Импортировать STEP из указанного пути.
    ImportStep,
    /// Войти в режим 2D-эскиза.
    StartSketch,
    StartFaceSketch,
    StartPlaneSketch,
    PickSketchFace,
    /// Собрать профиль эскиза и создать фичу Extrude.
    SketchDone,
    EditSavedSketch,
    PreviewSavedSketch,
    /// Выйти из эскиза без создания фичи.
    SketchCancel,
    /// Восстановить деталь из найденного автосохранения.
    RestoreAutosave,
    /// Удалить найденное автосохранение.
    DiscardAutosave,
    Quit,
}

/// Действие таймлайна, накопленное во время отрисовки.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum TimelineAction {
    /// Выбрать фичу.
    Select(usize),
    /// Подавить/включить фичу.
    ToggleEnabled(usize),
    /// Спросить подтверждение удаления.
    RequestDelete(usize),
    /// Удалить фичу (после подтверждения).
    Delete(usize),
    /// Построить первые `built` фич (маркер «откатить до этой»).
    RollbackTo(usize),
    /// Снять маркер (построить всю историю).
    RollbackEnd,
    /// Переименовать фичу.
    Rename(usize, String),
}

/// Путь к числовому полю в JSON-описании фичи.
#[derive(Debug, Clone, Copy)]
enum JsonPath {
    /// Скалярное поле верхнего уровня (например, `radius`).
    Scalar(&'static str),
    /// Элемент массива верхнего уровня (например, `size[1]`).
    Item(&'static str, usize),
}

impl JsonPath {
    fn slot_mut(self, value: &mut serde_json::Value) -> Option<&mut serde_json::Value> {
        let obj = value.as_object_mut()?;
        match self {
            Self::Scalar(key) => Some(
                obj.entry(key.to_string())
                    .or_insert(serde_json::Value::Null),
            ),
            Self::Item(key, index) => {
                let items = obj
                    .entry(key.to_string())
                    .or_insert_with(|| serde_json::Value::Array(Vec::new()));
                items.as_array_mut()?.get_mut(index)
            }
        }
    }

    fn set_number(self, value: &mut serde_json::Value, number: f64) -> bool {
        let Some(number) = serde_json::Number::from_f64(number) else {
            return false;
        };
        match self.slot_mut(value) {
            Some(slot) => {
                *slot = serde_json::Value::Number(number);
                true
            }
            None => false,
        }
    }

    fn set_string(self, value: &mut serde_json::Value, text: &str) -> bool {
        match self.slot_mut(value) {
            Some(slot) => {
                *slot = serde_json::Value::String(text.to_string());
                true
            }
            None => false,
        }
    }
}

/// Разбор полей черновика фичи: числа и выражения; исходные строки выражений
/// запоминаются вместе с JSON-путями для `expression_sources`.
struct FieldParser<'a> {
    env: &'a BTreeMap<String, f64>,
    expressions: Vec<(JsonPath, String)>,
}

impl FieldParser<'_> {
    fn float(&mut self, field: &str, path: JsonPath, raw: &str) -> Result<f64, CadError> {
        self.float_opt(field, Some(path), raw)
    }

    fn float_opt(
        &mut self,
        field: &str,
        path: Option<JsonPath>,
        raw: &str,
    ) -> Result<f64, CadError> {
        let text = raw.trim();
        if text.parse::<f64>().is_ok() {
            return parse_number(field, raw);
        }
        let value = expr::evaluate(text, self.env)
            .map_err(|err| CadError::InvalidParameter(format!("{field}: {err}")))?;
        if !value.is_finite() {
            return Err(CadError::InvalidParameter(format!(
                "{field}: выражение «{text}» не является конечным числом"
            )));
        }
        if let Some(path) = path {
            self.expressions.push((path, text.to_string()));
        }
        Ok(value)
    }

    fn uint(&self, field: &str, raw: &str) -> Result<u32, CadError> {
        parse_uint(field, raw)
    }
}

/// Исходное выражение поля фичи из `source` (если оно там есть), иначе число.
fn source_text(
    source: Option<&serde_json::Value>,
    key: &str,
    index: Option<usize>,
    number: f64,
) -> String {
    let value = source.and_then(|value| value.get(key));
    let value = match index {
        Some(index) => value.and_then(|value| value.get(index)),
        None => value,
    };
    value
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format_value(number))
}

/// Черновик редактора выбранной фичи.
///
/// Поля хранятся строками, чтобы egui не терял незавершённый ввод между
/// кадрами; разбор и пересборка происходят по кнопке «Применить». Черновик
/// синхронизируется с моделью при выборе другой фичи, загрузке, Reload,
/// успешном применении и сбросе полей.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FeatureEditor {
    /// Индекс выбранной фичи в [`Part::features`].
    pub(crate) selected: Option<usize>,
    /// Черновик `size` для `Box`.
    size: [String; 3],
    /// Черновик `at` для любой фичи.
    at: [String; 3],
    /// Черновик `radius` для `Cylinder`/`Sphere`/`Cone`, а также `Hole`,
    /// `FilletEdges` и `ChamferEdges` (для фаски — расстояние).
    radius: String,
    /// Черновик `height` для `Cylinder`/`Cone`/`Extrude`/`SketchExtrude`
    /// и `angle_deg` для `Revolve`.
    height: String,
    /// Черновик `depth` для `Hole` (пусто — насквозь).
    depth: String,
    pub(super) through_all: Option<crate::part::CutDirection>,
    // Restore the sketch's start plane if the previous automatic finite preset
    // displaced it. Do not undo a user's subsequent explicit position edit.
    fitted_axis: Option<(usize, String, String)>,
    /// Черновик `symmetric` для `Extrude`.
    symmetric: bool,
    /// Черновик `on_plane` для `Extrude` (`xy`/`xz`/`yz`).
    on_plane: String,
    /// Черновик `thickness` для `Shell`.
    thickness: String,
    /// Черновик `open_top` для `Shell`.
    open_top: bool,
    /// Черновик `edges` (JSON-селектор) для `FilletEdges`/`ChamferEdges`.
    edges: String,
    /// Черновик `of` (индекс фичи-источника) для `LinearPattern`/`Mirror`.
    of: String,
    /// Черновик `count` для `LinearPattern`.
    count: String,
    /// Черновики шага `dx`/`dy`/`dz` для `LinearPattern`.
    step: [String; 3],
    /// Черновик `angle_deg` для `CircularPattern`.
    angle: String,
    /// Черновик `axis` для `CircularPattern`.
    circular_axis: String,
    /// Черновик `plane` для `Mirror`.
    mirror_plane: String,
    /// Черновик `offset` для `Mirror`.
    offset: String,
    /// Черновик режима `add`/`cut`/`intersect`.
    mode: Mode,
}

impl FeatureEditor {
    pub(super) fn set_stock_cut(&mut self, axis: usize, start: f64, distance: f64) {
        self.undo_fitted_axis();
        self.through_all = None;
        self.fitted_axis = Some((axis, self.at[axis].clone(), start.to_string()));
        self.at[axis] = start.to_string();
        self.height = distance.to_string();
        self.symmetric = false;
        self.mode = Mode::Cut;
    }

    fn undo_fitted_axis(&mut self) {
        if let Some((axis, previous, fitted)) = self.fitted_axis.take()
            && self.at[axis] == fitted
        {
            self.at[axis] = previous;
        }
    }
    pub(super) fn set_through_all(&mut self) {
        self.undo_fitted_axis();
        self.through_all
            .get_or_insert(crate::part::CutDirection::Both);
    }
    pub(super) fn is_cut(&self) -> bool {
        self.mode == Mode::Cut
    }

    pub(crate) fn new() -> Self {
        Self {
            selected: None,
            size: std::array::from_fn(|_| "0".to_string()),
            at: std::array::from_fn(|_| "0".to_string()),
            radius: "0".to_string(),
            height: "0".to_string(),
            depth: String::new(),
            through_all: None,
            fitted_axis: None,
            symmetric: false,
            on_plane: "xy".to_string(),
            thickness: "0".to_string(),
            open_top: true,
            edges: String::new(),
            of: "0".to_string(),
            count: "2".to_string(),
            step: std::array::from_fn(|_| "0".to_string()),
            angle: "360".to_string(),
            circular_axis: "z".to_string(),
            mirror_plane: "yz".to_string(),
            offset: "0".to_string(),
            mode: Mode::Add,
        }
    }

    /// Заполняет черновик значениями фичи (неизменяемые поля остаются как есть,
    /// если фича `None`). `source` — исходный JSON фичи с выражениями: строки
    /// показываются в полях вместо разрешённых чисел.
    fn sync(&mut self, feature: Option<&Feature>, source: Option<&serde_json::Value>) {
        let Some(feature) = feature else {
            return;
        };
        self.through_all = None;
        self.fitted_axis = None;
        match feature.kind.clone() {
            FeatureKind::FaceSketchBoss(boss) => {
                self.height = source_text(source, "height", None, boss.height);
                self.at = ["0".into(), "0".into(), "0".into()];
                self.symmetric = false;
                self.mode = Mode::Add;
            }
            FeatureKind::ThroughAllCut(cut) => {
                self.through_all = Some(cut.direction);
                self.mode = Mode::Cut;
                self.on_plane = cut.on_plane.unwrap_or_else(|| "xy".into());
                self.at = std::array::from_fn(|i| source_text(source, "at", Some(i), cut.at[i]));
            }
            FeatureKind::Box { size, at, mode } => {
                self.size = std::array::from_fn(|i| source_text(source, "size", Some(i), size[i]));
                self.at = std::array::from_fn(|i| source_text(source, "at", Some(i), at[i]));
                self.mode = mode;
            }
            FeatureKind::Cylinder {
                radius,
                height,
                at,
                mode,
                ..
            } => {
                self.radius = source_text(source, "radius", None, radius);
                self.height = source_text(source, "height", None, height);
                self.at = std::array::from_fn(|i| source_text(source, "at", Some(i), at[i]));
                self.mode = mode;
            }
            FeatureKind::Sphere {
                radius, at, mode, ..
            } => {
                self.radius = source_text(source, "radius", None, radius);
                self.at = std::array::from_fn(|i| source_text(source, "at", Some(i), at[i]));
                self.mode = mode;
            }
            FeatureKind::Cone {
                radius,
                height,
                at,
                mode,
                ..
            } => {
                self.radius = source_text(source, "radius", None, radius);
                self.height = source_text(source, "height", None, height);
                self.at = std::array::from_fn(|i| source_text(source, "at", Some(i), at[i]));
                self.mode = mode;
            }
            FeatureKind::SketchExtrude {
                height, at, mode, ..
            } => {
                self.height = source_text(source, "height", None, height);
                self.at = std::array::from_fn(|i| source_text(source, "at", Some(i), at[i]));
                self.mode = mode;
            }
            FeatureKind::Revolve {
                angle_deg,
                at,
                mode,
                ..
            } => {
                // Угол живёт в поле `height`: отдельного поля в черновике нет,
                // а в редакторе это единственный числовой параметр фичи.
                self.height = source_text(source, "angle_deg", None, angle_deg);
                self.at = std::array::from_fn(|i| source_text(source, "at", Some(i), at[i]));
                self.mode = mode;
            }
            FeatureKind::FilletAll { radius } => {
                self.radius = source_text(source, "radius", None, radius);
            }
            FeatureKind::ChamferAll { distance } => {
                self.radius = source_text(source, "distance", None, distance);
            }
            FeatureKind::Hole {
                radius,
                depth,
                at,
                mode,
            } => {
                self.radius = source_text(source, "radius", None, radius);
                self.depth = depth
                    .map(|depth| source_text(source, "depth", None, depth))
                    .unwrap_or_default();
                self.at = std::array::from_fn(|i| source_text(source, "at", Some(i), at[i]));
                self.mode = mode;
            }
            FeatureKind::Extrude {
                height,
                symmetric,
                on_plane,
                at,
                mode,
                ..
            } => {
                self.height = source_text(source, "height", None, height);
                self.symmetric = symmetric;
                self.on_plane = on_plane.unwrap_or_else(|| "xy".to_string());
                self.at = std::array::from_fn(|i| source_text(source, "at", Some(i), at[i]));
                self.mode = mode;
            }
            FeatureKind::Shell {
                thickness,
                open_top,
            } => {
                self.thickness = source_text(source, "thickness", None, thickness);
                self.open_top = open_top;
            }
            FeatureKind::FilletEdges { radius, edges } => {
                self.radius = source_text(source, "radius", None, radius);
                self.edges = serde_json::to_string(&edges).unwrap_or_default();
            }
            FeatureKind::ChamferEdges { distance, edges } => {
                self.radius = source_text(source, "distance", None, distance);
                self.edges = serde_json::to_string(&edges).unwrap_or_default();
            }
            FeatureKind::LinearPattern {
                of,
                dx,
                dy,
                dz,
                count,
            } => {
                self.of = of.to_string();
                self.count = count.to_string();
                self.step = [
                    source_text(source, "dx", None, dx),
                    source_text(source, "dy", None, dy),
                    source_text(source, "dz", None, dz),
                ];
            }
            FeatureKind::CircularPattern {
                of,
                count,
                axis,
                at,
                angle_deg,
            } => {
                self.of = of.to_string();
                self.count = count.to_string();
                self.circular_axis = match axis {
                    crate::part::Axis::X => "x",
                    crate::part::Axis::Y => "y",
                    crate::part::Axis::Z => "z",
                }
                .to_string();
                self.at = std::array::from_fn(|i| source_text(source, "at", Some(i), at[i]));
                self.angle = source_text(source, "angle_deg", None, angle_deg);
            }
            FeatureKind::Mirror { of, plane, offset } => {
                self.of = of.to_string();
                self.mirror_plane = plane;
                self.offset = source_text(source, "offset", None, offset);
            }
            FeatureKind::Step { at, mode, .. } => {
                self.at = std::array::from_fn(|i| source_text(source, "at", Some(i), at[i]));
                self.mode = mode;
            }
            FeatureKind::Loft { mode, .. } => {
                self.mode = mode;
            }
            FeatureKind::Sweep { mode, .. } => {
                self.mode = mode;
            }
            FeatureKind::Coil {
                radius, at, mode, ..
            } => {
                self.radius = source_text(source, "radius", None, radius);
                self.at = std::array::from_fn(|i| source_text(source, "at", Some(i), at[i]));
                self.mode = mode;
            }
            FeatureKind::Scale { .. }
            | FeatureKind::Split { .. }
            | FeatureKind::Offset { .. }
            | FeatureKind::Thread { .. }
            | FeatureKind::Text { .. }
            | FeatureKind::Rib { .. } => {}
        }
    }

    /// Меняет выбранную фичу и подтягивает её параметры в черновик.
    pub(crate) fn select(
        &mut self,
        index: Option<usize>,
        feature: Option<&Feature>,
        source: Option<&serde_json::Value>,
    ) {
        self.selected = index;
        if feature.is_some() {
            self.sync(feature, source);
        }
    }

    /// Собирает новую фичу того же типа из полей черновика; `base` даёт
    /// неизменяемые поля (`segments`, `id`, `name`, `enabled`) и определяет
    /// вариант `FeatureKind`. В числовых полях допускаются числа и выражения:
    /// они вычисляются по `env`, а исходные строки возвращаются вторым
    /// элементом как JSON для `expression_sources`.
    pub(crate) fn parse(
        &self,
        base: &Feature,
        env: &BTreeMap<String, f64>,
    ) -> Result<(Feature, Option<serde_json::Value>), CadError> {
        let mut parser = FieldParser {
            env,
            expressions: Vec::new(),
        };
        let at_paths = [
            feature_field_path(&base.kind, "at_x").ok(),
            feature_field_path(&base.kind, "at_y").ok(),
            feature_field_path(&base.kind, "at_z").ok(),
        ];
        let at = [
            parser.float_opt("at.x", at_paths[0], &self.at[0])?,
            parser.float_opt("at.y", at_paths[1], &self.at[1])?,
            parser.float_opt("at.z", at_paths[2], &self.at[2])?,
        ];
        let mode = self.mode;
        let kind = match base.kind.clone() {
            FeatureKind::Box { .. } => FeatureKind::Box {
                size: [
                    parser.float("size.x", JsonPath::Item("size", 0), &self.size[0])?,
                    parser.float("size.y", JsonPath::Item("size", 1), &self.size[1])?,
                    parser.float("size.z", JsonPath::Item("size", 2), &self.size[2])?,
                ],
                at,
                mode,
            },
            FeatureKind::Cylinder { segments, .. } => FeatureKind::Cylinder {
                radius: parser.float("radius", JsonPath::Scalar("radius"), &self.radius)?,
                height: parser.float("height", JsonPath::Scalar("height"), &self.height)?,
                segments,
                at,
                mode,
            },
            FeatureKind::Sphere { segments, .. } => FeatureKind::Sphere {
                radius: parser.float("radius", JsonPath::Scalar("radius"), &self.radius)?,
                segments,
                at,
                mode,
            },
            FeatureKind::Cone { segments, .. } => FeatureKind::Cone {
                radius: parser.float("radius", JsonPath::Scalar("radius"), &self.radius)?,
                height: parser.float("height", JsonPath::Scalar("height"), &self.height)?,
                segments,
                at,
                mode,
            },
            FeatureKind::FaceSketchBoss(mut boss) => {
                boss.height = parser.float("height", JsonPath::Scalar("height"), &self.height)?;
                FeatureKind::FaceSketchBoss(boss)
            }
            FeatureKind::ThroughAllCut(mut cut) => {
                cut.at = at;
                cut.direction = self.through_all.unwrap_or(cut.direction);
                FeatureKind::ThroughAllCut(cut)
            }
            FeatureKind::Extrude { profile, .. } => {
                let on_plane = if matches!(&profile, Profile::SketchV1 { sketch } if sketch.plane.is_some())
                {
                    None
                } else {
                    parse_optional_plane(&self.on_plane)
                };
                if let Some(direction) = self.through_all {
                    FeatureKind::ThroughAllCut(crate::part::ThroughAll {
                        profile,
                        direction,
                        on_plane,
                        at,
                    })
                } else {
                    FeatureKind::Extrude {
                        profile,
                        height: parser.float("height", JsonPath::Scalar("height"), &self.height)?,
                        symmetric: self.symmetric,
                        on_plane,
                        at,
                        mode,
                    }
                }
            }
            FeatureKind::SketchExtrude { sketch, .. } => FeatureKind::SketchExtrude {
                sketch,
                height: parser.float("height", JsonPath::Scalar("height"), &self.height)?,
                at,
                mode,
            },
            FeatureKind::Revolve { profile, .. } => FeatureKind::Revolve {
                profile,
                angle_deg: parser.float(
                    "angle_deg",
                    JsonPath::Scalar("angle_deg"),
                    &self.height,
                )?,
                at,
                mode,
            },
            FeatureKind::FilletAll { .. } => FeatureKind::FilletAll {
                radius: parser.float("radius", JsonPath::Scalar("radius"), &self.radius)?,
            },
            FeatureKind::ChamferAll { .. } => FeatureKind::ChamferAll {
                distance: parser.float("distance", JsonPath::Scalar("distance"), &self.radius)?,
            },
            FeatureKind::Hole { .. } => FeatureKind::Hole {
                radius: parser.float("radius", JsonPath::Scalar("radius"), &self.radius)?,
                depth: if self.depth.trim().is_empty() {
                    None
                } else {
                    Some(parser.float("depth", JsonPath::Scalar("depth"), &self.depth)?)
                },
                at,
                mode,
            },
            FeatureKind::Shell { .. } => FeatureKind::Shell {
                thickness: parser.float(
                    "thickness",
                    JsonPath::Scalar("thickness"),
                    &self.thickness,
                )?,
                open_top: self.open_top,
            },
            FeatureKind::FilletEdges { .. } => FeatureKind::FilletEdges {
                radius: parser.float("radius", JsonPath::Scalar("radius"), &self.radius)?,
                edges: parse_edges(&self.edges)?,
            },
            FeatureKind::ChamferEdges { .. } => FeatureKind::ChamferEdges {
                distance: parser.float("distance", JsonPath::Scalar("distance"), &self.radius)?,
                edges: parse_edges(&self.edges)?,
            },
            FeatureKind::LinearPattern { .. } => FeatureKind::LinearPattern {
                of: parser.uint("of", &self.of)? as usize,
                dx: parser.float("dx", JsonPath::Scalar("dx"), &self.step[0])?,
                dy: parser.float("dy", JsonPath::Scalar("dy"), &self.step[1])?,
                dz: parser.float("dz", JsonPath::Scalar("dz"), &self.step[2])?,
                count: parser.uint("count", &self.count)?,
            },
            FeatureKind::CircularPattern { .. } => FeatureKind::CircularPattern {
                of: parser.uint("of", &self.of)? as usize,
                count: parser.uint("count", &self.count)?,
                axis: parse_axis(&self.circular_axis)?,
                at,
                angle_deg: parser.float("angle_deg", JsonPath::Scalar("angle_deg"), &self.angle)?,
            },
            FeatureKind::Mirror { .. } => FeatureKind::Mirror {
                of: parser.uint("of", &self.of)? as usize,
                plane: self.mirror_plane.trim().to_string(),
                offset: parser.float("offset", JsonPath::Scalar("offset"), &self.offset)?,
            },
            FeatureKind::Step { path, scale, .. } => FeatureKind::Step {
                path,
                at,
                scale,
                mode,
            },
            FeatureKind::Loft {
                sections, ruled, ..
            } => FeatureKind::Loft {
                sections,
                ruled,
                mode,
            },
            FeatureKind::Sweep {
                profile,
                path,
                frame,
                ..
            } => FeatureKind::Sweep {
                profile,
                path,
                frame,
                mode,
            },
            FeatureKind::Coil {
                wire_radius,
                pitch,
                turns,
                axis,
                handedness,
                ..
            } => FeatureKind::Coil {
                radius: parser.float("radius", JsonPath::Scalar("radius"), &self.radius)?,
                wire_radius,
                pitch,
                turns,
                at,
                axis,
                handedness,
                mode,
            },
            FeatureKind::Scale { factor, center } => FeatureKind::Scale { factor, center },
            FeatureKind::Split {
                point,
                normal,
                keep,
            } => FeatureKind::Split {
                point,
                normal,
                keep,
            },
            FeatureKind::Offset { distance } => FeatureKind::Offset { distance },
            FeatureKind::Thread { .. } | FeatureKind::Text { .. } | FeatureKind::Rib { .. } => {
                base.kind.clone()
            }
        };
        let feature = Feature {
            id: base.id,
            name: base.name.clone(),
            enabled: base.enabled,
            folder: base.folder,
            kind,
        };
        let source = if parser.expressions.is_empty() {
            None
        } else {
            let mut value = serde_json::to_value(&feature)
                .map_err(|err| CadError::InvalidParameter(format!("сериализация фичи: {err}")))?;
            for (path, text) in &parser.expressions {
                if !path.set_string(&mut value, text) {
                    return Err(CadError::InvalidParameter(format!(
                        "поле фичи для выражения «{text}» не найдено"
                    )));
                }
            }
            Some(value)
        };
        Ok((feature, source))
    }
}

/// Черновик окна «Параметры»: строки таблицы и поля нового параметра.
#[derive(Debug, Clone, Default)]
pub(crate) struct ParameterRow {
    /// Имя параметра.
    pub(crate) name: String,
    /// Текст выражения или числа (редактируется в поле).
    pub(crate) expression: String,
    /// Вычисленное значение, если выражение разрешилось.
    pub(crate) resolved: Option<f64>,
    /// Текст ошибки выражения, если есть.
    pub(crate) error: Option<String>,
}

/// Состояние окна «Параметры» в [`QcApp`].
#[derive(Debug, Clone, Default)]
pub(crate) struct ParametersEditor {
    /// Текущие параметры детали.
    pub(crate) rows: Vec<ParameterRow>,
    /// Имя нового параметра.
    pub(crate) new_name: String,
    /// Значение нового параметра (число или выражение).
    pub(crate) new_value: String,
    /// Текст последней ошибки окна.
    pub(crate) error: Option<String>,
}

/// Состояние мастера отверстий.
#[derive(Debug, Clone)]
pub(crate) struct HoleWizard {
    /// Индекс выбранного крепежа в [`BOLT_TABLE`].
    pub(crate) bolt: usize,
    /// Сквозное (true) или глухое отверстие.
    pub(crate) through: bool,
    /// Глубина глухого отверстия, мм.
    pub(crate) depth: f64,
    /// Координата X центра, мм.
    pub(crate) x: f64,
    /// Координата Y центра, мм.
    pub(crate) y: f64,
}

impl Default for HoleWizard {
    fn default() -> Self {
        Self {
            bolt: 2, // M3
            through: true,
            depth: 10.0,
            x: 0.0,
            y: 0.0,
        }
    }
}
impl QcApp {
    // ---- редактирование детали ----

    /// Меняет числовой параметр фичи `index` и сразу пересобирает деталь.
    ///
    /// Ключи (регистр и `.`/`_` не важны):
    /// - `Box`: `size_x`/`size_y`/`size_z` (алиасы `x`/`y`/`z`), `at_x`/`at_y`/`at_z`;
    /// - `Cylinder`/`Cone`: `radius` (`r`), `height` (`h`), `at_x`/`at_y`/`at_z`;
    /// - `Sphere`: `radius` (`r`), `at_x`/`at_y`/`at_z`.
    ///
    /// При ошибке разбора/построения статус — [`Status::Error`], а `part`,
    /// тело, сетка и камера остаются прежними.
    ///
    /// # Errors
    /// [`CadError::InvalidParameter`], если деталь не загружена, индекс или
    /// ключ неверны либо значение не проходит проверку ядра.
    pub fn set_feature_param(
        &mut self,
        index: usize,
        key: &str,
        value: f64,
    ) -> Result<(), CadError> {
        let mut part = match self.part.clone() {
            Some(part) => part,
            None => {
                return self.fail(CadError::InvalidParameter(
                    "нет загруженной детали — загрузите part.json".to_string(),
                ));
            }
        };
        if part.features.get(index).is_some_and(|feature| {
            matches!(
                feature.kind,
                FeatureKind::FaceSketchBoss(_)
                    | FeatureKind::Extrude {
                        profile: Profile::SketchV1 { .. },
                        ..
                    }
            )
        }) {
            // Numeric inspector/API edits must not erase unrelated driving formulas.
            return self.set_feature_expression(index, key, &value.to_string());
        }
        let Some(feature) = part.features.get_mut(index) else {
            return self.fail(CadError::InvalidParameter(format!(
                "фича {index}: в детали {} фич(и)",
                part.features.len()
            )));
        };
        if let Err(err) = feature.set_param(key, value) {
            return self.fail(err);
        }
        if let Err(err) = validate_kind(&feature.kind) {
            return self.fail(err);
        }
        let id = feature.id;
        part.clear_feature_expression_source(id);
        let label = format!("изменить {key}");
        self.commit_parameter_edit(part, &label)
    }

    /// Устанавливает числовое поле фичи `index` из строки: число или выражение
    /// (например, `width/2`). Выражение проверяется и сразу вычисляется, а его
    /// исходная строка сохраняется в `expression_sources` (`to_json` пишет её
    /// обратно в поле). Числовая строка заменяет выражение числом. При ошибке
    /// (неизвестный параметр, синтаксис, недопустимое значение ядра) статус —
    /// [`Status::Error`], а деталь не меняется.
    ///
    /// Ключи те же, что у [`QcApp::set_feature_param`].
    ///
    /// # Errors
    /// [`CadError::InvalidParameter`], если нет детали, индекс/ключ неверны
    /// или выражение не разрешается.
    pub fn set_feature_expression(
        &mut self,
        index: usize,
        key: &str,
        raw: &str,
    ) -> Result<(), CadError> {
        let mut part = match self.part.clone() {
            Some(part) => part,
            None => {
                return self.fail(CadError::InvalidParameter(
                    "нет загруженной детали — загрузите part.json".to_string(),
                ));
            }
        };
        let Some(feature) = part.features.get(index).cloned() else {
            return self.fail(CadError::InvalidParameter(format!(
                "фича {index}: в детали {} фич(и)",
                part.features.len()
            )));
        };
        let path = match feature_field_path(&feature.kind, key) {
            Ok(path) => path,
            Err(err) => return self.fail(err),
        };
        let text = raw.trim();
        if text.is_empty() {
            return self.fail(CadError::InvalidParameter(format!(
                "поле «{key}»: пустое значение"
            )));
        }
        let mut value = part.feature_value_preserving_expressions(&feature);
        if text.parse::<f64>().is_ok() {
            let number = match parse_number(key, text) {
                Ok(number) => number,
                Err(err) => return self.fail(err),
            };
            if !path.set_number(&mut value, number) {
                return self.fail(CadError::InvalidParameter(format!(
                    "фича {index}: поле «{key}» не найдено"
                )));
            }
        } else if !path.set_string(&mut value, text) {
            return self.fail(CadError::InvalidParameter(format!(
                "фича {index}: поле «{key}» не найдено"
            )));
        }
        let base = format!("features[{index}]");
        let resolved = match crate::part::resolve_feature_value(&value, &part.parameters, &base) {
            Ok(resolved) => resolved,
            Err(err) => return self.fail(err),
        };
        let resolved_feature: Feature = match serde_json::from_value(resolved.clone()) {
            Ok(feature) => feature,
            Err(err) => {
                return self.fail(CadError::InvalidParameter(format!("{base}: {err}")));
            }
        };
        if let Err(err) = validate_kind(&resolved_feature.kind) {
            return self.fail(err);
        }
        let id = feature.id;
        part.features[index] = resolved_feature;
        if value == resolved {
            part.clear_feature_expression_source(id);
        } else {
            part.set_feature_expression_source(id, value);
        }
        self.commit_parameter_edit(part, &format!("изменить {key}"))
    }

    /// Добавляет или изменяет именованный параметр `name`: число или выражение.
    /// После изменения пересчитываются выражения фич и тело детали.
    /// При ошибке имени/выражения деталь не меняется, текст ошибки — в статусе
    /// и в возвращаемом `Err`.
    ///
    /// # Errors
    /// [`CadError::InvalidParameter`] — нет детали, недопустимое имя, пустое/
    /// битое выражение, цикл параметров или неизвестный параметр.
    pub fn set_parameter(&mut self, name: &str, raw_value: &str) -> Result<(), CadError> {
        let name = name.trim();
        if let Err(err) = expr::validate_name(name) {
            return self.fail(CadError::InvalidParameter(err.to_string()));
        }
        let value = match parse_parameter_value(raw_value) {
            Ok(value) => value,
            Err(err) => return self.fail(err),
        };
        let Some(mut part) = self.part.clone() else {
            return self.fail(CadError::InvalidParameter(
                "нет загруженной детали — загрузите part.json".to_string(),
            ));
        };
        let mut params = part.parameters.clone();
        params.insert(name.to_string(), value);
        if let Err(err) = part.set_parameters(params) {
            return self.fail(err);
        }
        self.commit_parameter_edit(part, &format!("параметр {name}"))
    }

    /// Удаляет параметр `name`, если он не используется в выражениях других
    /// параметров и фич (иначе пересчёт возвращает ошибку и параметр остаётся).
    ///
    /// # Errors
    /// [`CadError::InvalidParameter`] — нет детали или параметра, либо после
    /// удаления выражения перестают разрешаться.
    pub fn remove_parameter(&mut self, name: &str) -> Result<(), CadError> {
        let name = name.trim();
        let Some(mut part) = self.part.clone() else {
            return self.fail(CadError::InvalidParameter(
                "нет загруженной детали — загрузите part.json".to_string(),
            ));
        };
        if !part.parameters.contains_key(name) {
            return self.fail(CadError::InvalidParameter(format!(
                "параметр «{name}» не найден"
            )));
        }
        let mut params = part.parameters.clone();
        params.remove(name);
        if let Err(err) = part.set_parameters(params) {
            return self.fail(err);
        }
        self.commit_parameter_edit(part, &format!("удалить параметр {name}"))
    }

    /// Открывает окно «Параметры» и перечитывает таблицу параметров детали.
    pub fn open_parameters_dialog(&mut self) {
        self.reload_parameters_editor();
        self.dialog = Dialog::Params;
    }

    /// Перечитывает таблицу параметров детали в окно «Параметры».
    pub(crate) fn reload_parameters_editor(&mut self) {
        let mut rows = Vec::new();
        if let Some(part) = &self.part {
            let detailed = expr::resolve_parameters_detailed(&part.parameters);
            for (name, value) in &part.parameters {
                rows.push(ParameterRow {
                    name: name.clone(),
                    expression: match value {
                        ParamValue::Number(number) => format_value(*number),
                        ParamValue::Text(text) => text.clone(),
                    },
                    resolved: detailed.values.get(name).copied(),
                    error: detailed
                        .errors
                        .get(name)
                        .map(ToString::to_string)
                        .or_else(|| detailed.fatal.as_ref().map(ToString::to_string)),
                });
            }
        }
        self.params_editor.rows = rows;
        self.params_editor.error = None;
    }
}

/// Подпись операции для меню «Правка → Отменить/Повторить».
pub(crate) fn history_label(command: &HistoryCommand) -> &'static str {
    match command {
        HistoryCommand::Add { .. } => "добавить фичу",
        HistoryCommand::Update { .. } => "изменить фичу",
        HistoryCommand::Delete { .. } => "удалить фичу",
        HistoryCommand::Move { .. } => "переместить фичу",
        HistoryCommand::Rename { .. } => "переименовать фичу",
        HistoryCommand::SetEnabled { enabled, .. } => {
            if *enabled {
                "включить фичу"
            } else {
                "подавить фичу"
            }
        }
        HistoryCommand::Duplicate { .. } => "дублировать фичу",
        HistoryCommand::SetRollback { .. } => "изменить откат истории",
    }
}

/// Строка «режим» для выпадающего списка и списка фич.
pub(crate) fn mode_label(mode: Mode) -> &'static str {
    match mode {
        Mode::Add => "add",
        Mode::Cut => "cut",
        Mode::Intersect => "intersect",
    }
}

/// Компактное представление числа для поля редактора: без хвостовых нулей,
/// `-0` нормализуется в `0`.
pub(crate) fn format_value(value: f64) -> String {
    if !value.is_finite() {
        return value.to_string();
    }
    if value == 0.0 {
        return "0".to_string();
    }
    value.to_string()
}

/// Разбирает число из поля редактора; пустая строка и `NaN`/`∞` — ошибка.
fn parse_number(field: &str, raw: &str) -> Result<f64, CadError> {
    let text = raw.trim();
    let value: f64 = text.parse().map_err(|_| {
        CadError::InvalidParameter(format!("{field}: ожидается число, получено «{text}»"))
    })?;
    if !value.is_finite() {
        return Err(CadError::InvalidParameter(format!(
            "{field}: ожидается конечное число, получено «{text}»"
        )));
    }
    Ok(value)
}

/// Путь к числовому полю фичи по ключу редактора (`size_x`, `radius`, ...).
fn feature_field_path(kind: &FeatureKind, key: &str) -> Result<JsonPath, CadError> {
    let key = key.trim().to_ascii_lowercase().replace('.', "_");
    let at = |name: &str| match name {
        "at_x" | "at0" => Some(JsonPath::Item("at", 0)),
        "at_y" | "at1" => Some(JsonPath::Item("at", 1)),
        "at_z" | "at2" => Some(JsonPath::Item("at", 2)),
        _ => None,
    };
    let path = match kind {
        FeatureKind::Box { .. } => match key.as_str() {
            "size_x" | "size0" | "x" => Some(JsonPath::Item("size", 0)),
            "size_y" | "size1" | "y" => Some(JsonPath::Item("size", 1)),
            "size_z" | "size2" | "z" => Some(JsonPath::Item("size", 2)),
            _ => at(&key),
        },
        FeatureKind::Cylinder { .. } | FeatureKind::Cone { .. } => match key.as_str() {
            "radius" | "r" => Some(JsonPath::Scalar("radius")),
            "height" | "h" => Some(JsonPath::Scalar("height")),
            _ => at(&key),
        },
        FeatureKind::Sphere { .. } => match key.as_str() {
            "radius" | "r" => Some(JsonPath::Scalar("radius")),
            _ => at(&key),
        },
        FeatureKind::FaceSketchBoss(_) => match key.as_str() {
            "height" | "h" => Some(JsonPath::Scalar("height")),
            _ => None,
        },
        FeatureKind::ThroughAllCut(_) => at(&key),
        FeatureKind::Extrude { .. } | FeatureKind::SketchExtrude { .. } => match key.as_str() {
            "height" | "h" => Some(JsonPath::Scalar("height")),
            _ => at(&key),
        },
        FeatureKind::Revolve { .. } => match key.as_str() {
            "angle" | "angle_deg" | "a" | "height" | "h" => Some(JsonPath::Scalar("angle_deg")),
            _ => at(&key),
        },
        FeatureKind::FilletAll { .. } | FeatureKind::FilletEdges { .. } => match key.as_str() {
            "radius" | "r" => Some(JsonPath::Scalar("radius")),
            _ => None,
        },
        FeatureKind::ChamferAll { .. }
        | FeatureKind::ChamferEdges { .. }
        | FeatureKind::Offset { .. } => match key.as_str() {
            "distance" | "d" => Some(JsonPath::Scalar("distance")),
            _ => None,
        },
        FeatureKind::Hole { .. } => match key.as_str() {
            "radius" | "r" => Some(JsonPath::Scalar("radius")),
            "depth" | "d" => Some(JsonPath::Scalar("depth")),
            _ => at(&key),
        },
        FeatureKind::Shell { .. } => match key.as_str() {
            "thickness" | "t" => Some(JsonPath::Scalar("thickness")),
            _ => None,
        },
        FeatureKind::LinearPattern { .. } => match key.as_str() {
            "dx" => Some(JsonPath::Scalar("dx")),
            "dy" => Some(JsonPath::Scalar("dy")),
            "dz" => Some(JsonPath::Scalar("dz")),
            _ => None,
        },
        FeatureKind::CircularPattern { .. } => match key.as_str() {
            "angle_deg" | "angle" | "a" => Some(JsonPath::Scalar("angle_deg")),
            _ => at(&key),
        },
        FeatureKind::Mirror { .. } => match key.as_str() {
            "offset" => Some(JsonPath::Scalar("offset")),
            _ => None,
        },
        FeatureKind::Coil { .. } => match key.as_str() {
            "radius" | "r" => Some(JsonPath::Scalar("radius")),
            _ => at(&key),
        },
        FeatureKind::Step { .. } => match key.as_str() {
            "scale" => Some(JsonPath::Scalar("scale")),
            _ => at(&key),
        },
        FeatureKind::Text { .. } => match key.as_str() {
            "height" | "h" => Some(JsonPath::Scalar("height")),
            "depth" | "d" => Some(JsonPath::Scalar("depth")),
            _ => at(&key),
        },
        _ => None,
    };
    path.ok_or_else(|| {
        CadError::InvalidParameter(format!(
            "у фичи {} нет параметра «{key}» (size_x/size_y/size_z, radius, height, at_x/at_y/at_z, angle_deg)",
            kind.type_name()
        ))
    })
}

/// Разбирает значение параметра из поля ввода: конечное число или выражение.
fn parse_parameter_value(raw: &str) -> Result<ParamValue, CadError> {
    let text = raw.trim();
    if text.is_empty() {
        return Err(CadError::InvalidParameter(
            "E035: пустое выражение параметра".to_string(),
        ));
    }
    if let Ok(number) = text.parse::<f64>() {
        if number.is_finite() {
            return Ok(ParamValue::Number(number));
        }
        return Err(CadError::InvalidParameter(format!(
            "E032: значение параметра не является конечным числом: «{text}»"
        )));
    }
    Ok(ParamValue::Text(text.to_string()))
}

/// Разбирает неотрицательное целое из поля редактора (`of`, `count`).
fn parse_uint(field: &str, raw: &str) -> Result<u32, CadError> {
    let text = raw.trim();
    text.parse().map_err(|_| {
        CadError::InvalidParameter(format!(
            "{field}: ожидается целое неотрицательное число, получено «{text}»"
        ))
    })
}

/// Ось вращения кругового массива из текстового поля редактора.
fn parse_axis(raw: &str) -> Result<crate::part::Axis, CadError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "x" => Ok(crate::part::Axis::X),
        "y" => Ok(crate::part::Axis::Y),
        "z" => Ok(crate::part::Axis::Z),
        other => Err(CadError::InvalidParameter(format!(
            "axis: ожидается x, y или z, получено «{other}»"
        ))),
    }
}

/// Пустая строка/`xy` → `None` (плоскость XY по умолчанию), иначе строка.
fn parse_optional_plane(raw: &str) -> Option<String> {
    let text = raw.trim();
    if text.is_empty() || text.eq_ignore_ascii_case("xy") {
        None
    } else {
        Some(text.to_lowercase())
    }
}

/// Разбирает JSON-селектор рёбер из поля редактора.
fn parse_edges(raw: &str) -> Result<EdgeSelector, CadError> {
    serde_json::from_str(raw.trim()).map_err(|err| {
        CadError::InvalidParameter(format!(
            "edges: ожидается JSON-селектор (например {{\"dir\":[0,0,1],\"tol\":0.05}}): {err}"
        ))
    })
}

/// Строка редактора «подпись — текстовое поле» (число или выражение).
fn number_row(ui: &mut egui::Ui, label: &str, value: &mut String) {
    number_row_with_id(ui, label, value, None);
}

fn number_row_with_id(ui: &mut egui::Ui, label: &str, value: &mut String, id: Option<egui::Id>) {
    ui.label(label);
    let mut input =
        egui::TextEdit::singleline(value).desired_width(ui.available_width().clamp(62.0, 115.0));
    if let Some(id) = id {
        input = input.id(id);
    }
    ui.add(input)
        .on_hover_text("Число или выражение (например, width/2)");
    ui.end_row();
}

fn choice_row(ui: &mut egui::Ui, label: &str, value: &mut String, options: &[&str]) {
    ui.label(label);
    egui::ComboBox::from_id_salt(label)
        .selected_text(value.to_uppercase())
        .show_ui(ui, |ui| {
            for &option in options {
                if ui
                    .selectable_label(value == option, option.to_uppercase())
                    .clicked()
                {
                    *value = option.to_string();
                }
            }
        });
    ui.end_row();
}

fn source_row(ui: &mut egui::Ui, editor: &mut FeatureEditor, sources: Option<&[(usize, String)]>) {
    if let Some(sources) = sources.filter(|sources| !sources.is_empty()) {
        ui.label("Источник");
        let text = sources
            .iter()
            .find(|(index, _)| editor.of.parse::<usize>().ok() == Some(*index))
            .map_or("Выбрать", |(_, label)| label.as_str());
        egui::ComboBox::from_id_salt("qc-pattern-source")
            .width(110.0)
            .selected_text(text)
            .show_ui(ui, |ui| {
                for (index, label) in sources {
                    ui.selectable_value(&mut editor.of, index.to_string(), label);
                }
            });
        ui.end_row();
    } else {
        number_row(ui, "Индекс источника с 0", &mut editor.of);
    }
}

/// Общие числовые поля текущей или новой операции.
pub(crate) fn feature_fields_ui(
    ui: &mut egui::Ui,
    editor: &mut FeatureEditor,
    feature: &Feature,
    sources: Option<&[(usize, String)]>,
    allow_boolean: bool,
) {
    egui::Grid::new("qc-feature-editor")
        .num_columns(2)
        .spacing([8.0, 4.0])
        .show(ui, |ui| {
            match &feature.kind {
                FeatureKind::Box { .. } => {
                    number_row(ui, "Ширина X, мм", &mut editor.size[0]);
                    number_row(ui, "Глубина Y, мм", &mut editor.size[1]);
                    number_row(ui, "Высота Z, мм", &mut editor.size[2]);
                }
                FeatureKind::Cylinder { .. } | FeatureKind::Cone { .. } => {
                    number_row(ui, "Радиус, мм", &mut editor.radius);
                    number_row(ui, "Высота, мм", &mut editor.height);
                }
                FeatureKind::Sphere { .. } => {
                    number_row(ui, "Радиус, мм", &mut editor.radius);
                }
                FeatureKind::SketchExtrude { .. } => {
                    number_row(ui, "Высота, мм", &mut editor.height);
                }
                FeatureKind::Revolve { .. } => {
                    number_row(ui, "Угол, °", &mut editor.height);
                }
                FeatureKind::FilletAll { .. } => {
                    number_row(ui, "Радиус, мм", &mut editor.radius);
                }
                FeatureKind::ChamferAll { .. } => {
                    number_row(ui, "Отступ, мм", &mut editor.radius);
                }
                FeatureKind::Hole { .. } => {
                    number_row(ui, "Радиус, мм", &mut editor.radius);
                    number_row(ui, "Глубина (— насквозь)", &mut editor.depth);
                }
                FeatureKind::FaceSketchBoss(boss) => {
                    number_row_with_id(
                        ui,
                        "Высота выступа, мм",
                        &mut editor.height,
                        Some(egui::Id::unique("qc-face-boss-height")),
                    );
                    ui.label("Опорная грань");
                    ui.label(format!(
                        "#{} · {}",
                        boss.support.source_feature_id,
                        boss.support.side.label()
                    ));
                    ui.end_row();
                }
                FeatureKind::ThroughAllCut(_) | FeatureKind::Extrude { .. }
                    if editor.through_all.is_some() =>
                {
                    use crate::part::CutDirection::*;
                    let direction = editor.through_all.as_mut().unwrap();
                    ui.label("Направление");
                    egui::ComboBox::from_id_salt("qc-through-all-direction")
                        .selected_text(direction.label())
                        .show_ui(ui, |ui| {
                            for d in [Both, Forward, Reverse] {
                                ui.selectable_value(direction, d, d.label());
                            }
                        });
                    ui.end_row();
                }
                FeatureKind::ThroughAllCut(_) => {
                    ui.label("Адаптивный вырез");
                    ui.end_row();
                }
                FeatureKind::Extrude { profile, .. } => {
                    number_row_with_id(
                        ui,
                        if editor.is_cut() {
                            "Длина выреза, мм"
                        } else {
                            "Высота, мм"
                        },
                        &mut editor.height,
                        Some(egui::Id::unique("qc-feature-extrude-height")),
                    );
                    ui.label("Симметрично");
                    ui.checkbox(&mut editor.symmetric, "");
                    ui.end_row();
                    if let Profile::SketchV1 { sketch } = profile
                        && let Some(plane) = sketch.plane
                    {
                        ui.label("Плоскость эскиза");
                        ui.label(SketchPlanePreset::label_of(plane));
                        ui.end_row();
                    } else {
                        choice_row(ui, "Плоскость", &mut editor.on_plane, &["xy", "xz", "yz"]);
                    }
                }
                FeatureKind::Shell { .. } => {
                    number_row(ui, "Толщина, мм", &mut editor.thickness);
                    ui.label("Открыть верх");
                    ui.checkbox(&mut editor.open_top, "");
                    ui.end_row();
                }
                FeatureKind::FilletEdges { .. } => {
                    number_row(ui, "Радиус, мм", &mut editor.radius);
                    number_row(ui, "Селектор рёбер", &mut editor.edges);
                }
                FeatureKind::ChamferEdges { .. } => {
                    number_row(ui, "Отступ, мм", &mut editor.radius);
                    number_row(ui, "Селектор рёбер", &mut editor.edges);
                }
                FeatureKind::LinearPattern { .. } => {
                    source_row(ui, editor, sources);
                    number_row(ui, "Количество", &mut editor.count);
                    number_row(ui, "Шаг X, мм", &mut editor.step[0]);
                    number_row(ui, "Шаг Y, мм", &mut editor.step[1]);
                    number_row(ui, "Шаг Z, мм", &mut editor.step[2]);
                }
                FeatureKind::CircularPattern { .. } => {
                    source_row(ui, editor, sources);
                    number_row(ui, "Количество", &mut editor.count);
                    choice_row(
                        ui,
                        "Ось вращения",
                        &mut editor.circular_axis,
                        &["x", "y", "z"],
                    );
                    number_row(ui, "угол °", &mut editor.angle);
                }
                FeatureKind::Mirror { .. } => {
                    source_row(ui, editor, sources);
                    choice_row(
                        ui,
                        "Плоскость",
                        &mut editor.mirror_plane,
                        &["yz", "xz", "xy"],
                    );
                    number_row(ui, "Отступ, мм", &mut editor.offset);
                }
                FeatureKind::Step { path, .. } => {
                    ui.label("STEP (без истории)");
                    ui.weak(path.as_str());
                    ui.end_row();
                }
                FeatureKind::Loft { .. } => {
                    ui.label("сечения loop");
                    ui.weak("задаются в JSON");
                    ui.end_row();
                }
                FeatureKind::Sweep { .. } => {
                    ui.label("траектория sweep");
                    ui.weak("задаётся в JSON");
                    ui.end_row();
                }
                FeatureKind::Coil { .. } => {
                    number_row(ui, "Радиус, мм", &mut editor.radius);
                }
                FeatureKind::Scale { .. }
                | FeatureKind::Split { .. }
                | FeatureKind::Offset { .. }
                | FeatureKind::Thread { .. }
                | FeatureKind::Text { .. }
                | FeatureKind::Rib { .. } => {
                    ui.label("параметры");
                    ui.weak("задаются в JSON");
                    ui.end_row();
                }
            }
            if matches!(
                feature.kind,
                FeatureKind::Box { .. }
                    | FeatureKind::Cylinder { .. }
                    | FeatureKind::Sphere { .. }
                    | FeatureKind::Cone { .. }
                    | FeatureKind::ThroughAllCut(_)
                    | FeatureKind::SketchExtrude { .. }
                    | FeatureKind::Extrude { .. }
                    | FeatureKind::Revolve { .. }
                    | FeatureKind::Coil { .. }
                    | FeatureKind::Step { .. }
                    | FeatureKind::Hole { .. }
                    | FeatureKind::CircularPattern { .. }
            ) {
                number_row(ui, "Положение X, мм", &mut editor.at[0]);
                number_row(ui, "Положение Y, мм", &mut editor.at[1]);
                if !matches!(feature.kind, FeatureKind::Hole { .. })
                    || !editor.depth.trim().is_empty()
                {
                    number_row(ui, "Положение Z, мм", &mut editor.at[2]);
                }
            }
            if editor.through_all.is_none()
                && feature.kind.mode().is_some()
                && !matches!(
                    feature.kind,
                    FeatureKind::Hole { .. }
                        | FeatureKind::FaceSketchBoss(_)
                        | FeatureKind::Thread { .. }
                        | FeatureKind::Text { .. }
                        | FeatureKind::Rib { .. }
                )
            {
                ui.label("Операция");
                if allow_boolean {
                    egui::ComboBox::from_id_salt("qc-feature-mode")
                        .selected_text(super::workbench::studio_mode_label(editor.mode))
                        .show_ui(ui, |ui| {
                            for mode in [Mode::Add, Mode::Cut, Mode::Intersect] {
                                ui.selectable_value(
                                    &mut editor.mode,
                                    mode,
                                    super::workbench::studio_mode_label(mode),
                                );
                            }
                        });
                } else {
                    ui.label(super::workbench::studio_mode_label(editor.mode));
                }
                ui.end_row();
            }
        });
}

pub(crate) fn feature_editor_ui(
    ui: &mut egui::Ui,
    editor: &mut FeatureEditor,
    _index: usize,
    feature: &Feature,
) -> PanelAction {
    feature_fields_ui(ui, editor, feature, None, true);
    let mut action = PanelAction::None;
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        if ui.button("Применить").clicked() {
            action = PanelAction::Apply;
        }
        if ui.button("Сбросить поля").clicked() {
            action = PanelAction::ResetDraft;
        }
    });
    action
}

/// Название 2D-профиля для списка фич.
fn profile_kind(profile: &Profile) -> &'static str {
    match profile {
        Profile::Circle { .. } => "круг",
        Profile::Polygon { .. } => "полигон",
        Profile::Plate { .. } => "пластина",
        Profile::SketchV1 { .. } => "точный эскиз",
    }
}

/// Параметры фичи и режим применения одной строкой.
pub(crate) fn feature_params(feature: &Feature) -> String {
    // Операции над телом не имеют режима: режим показывается только у примитивов.
    let (params, mode) = match &feature.kind {
        FeatureKind::Box { size, mode, .. } => (
            format!("{:.2}×{:.2}×{:.2}", size[0], size[1], size[2]),
            Some(*mode),
        ),
        FeatureKind::Cylinder {
            radius,
            height,
            mode,
            ..
        } => (format!("r={radius:.2}, h={height:.2}"), Some(*mode)),
        FeatureKind::Sphere { radius, mode, .. } => (format!("r={radius:.2}"), Some(*mode)),
        FeatureKind::Cone {
            radius,
            height,
            mode,
            ..
        } => (format!("r={radius:.2}, h={height:.2}"), Some(*mode)),
        FeatureKind::FaceSketchBoss(boss) => (
            format!(
                "#{} · {} · h={:.2}",
                boss.support.source_feature_id,
                boss.support.side.label(),
                boss.height
            ),
            Some(Mode::Add),
        ),
        FeatureKind::ThroughAllCut(cut) => (
            format!("Сквозь всё · {}", cut.direction.label()),
            Some(Mode::Cut),
        ),
        FeatureKind::Extrude {
            profile,
            height,
            symmetric,
            on_plane,
            mode,
            ..
        } => (
            format!(
                "{}, h={height:.2}{}{}",
                profile_kind(profile),
                if *symmetric { ", sym" } else { "" },
                on_plane
                    .as_deref()
                    .map(|plane| format!(", {plane}"))
                    .unwrap_or_default()
            ),
            Some(*mode),
        ),
        FeatureKind::SketchExtrude {
            sketch,
            height,
            mode,
            ..
        } => (
            format!("скетч ({} точек), h={height:.2}", sketch.points.len()),
            Some(*mode),
        ),
        FeatureKind::Revolve {
            profile,
            angle_deg,
            mode,
            ..
        } => (
            format!("{}, angle={angle_deg:.2}°", profile_kind(profile)),
            Some(*mode),
        ),
        FeatureKind::FilletAll { radius } => (format!("r={radius:.2}"), None),
        FeatureKind::ChamferAll { distance } => (format!("d={distance:.2}"), None),
        FeatureKind::Hole {
            radius,
            depth,
            mode,
            ..
        } => (
            format!(
                "r={radius:.2}, {}",
                depth
                    .map(|depth| format!("h={depth:.2}"))
                    .unwrap_or_else(|| "насквозь".to_string())
            ),
            Some(*mode),
        ),
        FeatureKind::Shell { thickness, .. } => (format!("t={thickness:.2}"), None),
        FeatureKind::FilletEdges { radius, .. } => (format!("r={radius:.2}"), None),
        FeatureKind::ChamferEdges { distance, .. } => (format!("d={distance:.2}"), None),
        FeatureKind::LinearPattern {
            of,
            dx,
            dy,
            dz,
            count,
        } => (
            format!("of={of}, {count}×({dx:.2}, {dy:.2}, {dz:.2})"),
            None,
        ),
        FeatureKind::CircularPattern {
            of,
            count,
            axis,
            at,
            angle_deg,
        } => (
            format!(
                "of={of}, {count}×{angle_deg:.2}° {} @ ({:.2}, {:.2}, {:.2})",
                match axis {
                    crate::part::Axis::X => "x",
                    crate::part::Axis::Y => "y",
                    crate::part::Axis::Z => "z",
                },
                at[0],
                at[1],
                at[2]
            ),
            None,
        ),
        FeatureKind::Mirror { of, plane, offset } => {
            (format!("of={of}, {plane}, off={offset:.2}"), None)
        }
        FeatureKind::Step {
            path, scale, mode, ..
        } => (
            match scale {
                Some(scale) => format!("STEP {path}, ×{scale:.3}"),
                None => format!("STEP {path}"),
            },
            Some(*mode),
        ),
        FeatureKind::Loft {
            sections,
            ruled,
            mode,
        } => (
            format!(
                "сечений: {}, {}",
                sections.len(),
                if *ruled {
                    "линейчатый"
                } else {
                    "гладкий"
                }
            ),
            Some(*mode),
        ),
        FeatureKind::Sweep {
            profile,
            path,
            mode,
            ..
        } => (
            format!(
                "{}, {}",
                profile_kind(profile),
                match path {
                    crate::part::PathSpec::Polyline { points, .. } => {
                        format!("ломаная ({} точек)", points.len())
                    }
                    crate::part::PathSpec::Helix { .. } => "спираль".to_string(),
                    crate::part::PathSpec::Spline { .. } => "сплайн".to_string(),
                }
            ),
            Some(*mode),
        ),
        FeatureKind::Coil {
            radius,
            wire_radius,
            pitch,
            turns,
            mode,
            ..
        } => (
            format!(
                "r={radius:.2}, провод {:.2}, шаг {pitch:.2}, витков {turns:.2}",
                wire_radius
            ),
            Some(*mode),
        ),
        FeatureKind::Scale { factor, center } => (
            match center {
                Some(center) => format!(
                    "×{factor:.2} @ ({:.2}, {:.2}, {:.2})",
                    center[0], center[1], center[2]
                ),
                None => format!("×{factor:.2}, центр габарита"),
            },
            None,
        ),
        FeatureKind::Split {
            point,
            normal,
            keep,
        } => (
            format!(
                "точка ({:.1}, {:.1}, {:.1}), нормаль ({:.1}, {:.1}, {:.1}), {}",
                point[0],
                point[1],
                point[2],
                normal[0],
                normal[1],
                normal[2],
                match keep {
                    crate::part::SplitKeep::Positive => "positive",
                    crate::part::SplitKeep::Negative => "negative",
                }
            ),
            None,
        ),
        FeatureKind::Offset { distance } => (format!("distance={distance:.2}"), None),
        FeatureKind::Thread {
            kind,
            standard,
            diameter,
            pitch,
            length,
            mode,
            ..
        } => {
            let size = match standard {
                Some(standard) => standard.clone(),
                None => format!(
                    "⌀{:.2}×{:.2}",
                    diameter.unwrap_or(0.0),
                    pitch.unwrap_or(0.0)
                ),
            };
            let kind_label = match kind {
                crate::part::ThreadKind::External => "наруж.",
                crate::part::ThreadKind::Internal => "внут.",
            };
            (format!("{size} {kind_label} l={length:.2}"), *mode)
        }
        FeatureKind::Text {
            text,
            height,
            depth,
            at,
            mode,
        } => (
            format!(
                "«{}» h={height:.2} d={depth:.2} @ ({:.2}, {:.2}, {:.2})",
                text, at[0], at[1], at[2]
            ),
            Some(*mode),
        ),
        FeatureKind::Rib {
            start,
            end,
            thickness,
            height,
            mode,
        } => (
            format!(
                "({:.2}, {:.2}, {:.2})→({:.2}, {:.2}, {:.2}), t={thickness:.2}, h={height:.2}",
                start[0], start[1], start[2], end[0], end[1], end[2]
            ),
            Some(*mode),
        ),
    };
    let Some(mode) = mode else {
        return params;
    };
    let mode = mode_label(mode);
    format!("{params} [{mode}]")
}
