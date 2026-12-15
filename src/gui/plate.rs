//! Плита печати: модель стола с несколькими деталями, автораскладка
//! и методы `QcApp` для управления плитой.

use super::*;

/// Одна деталь на плите (GUI): тело, сетка и позиция на столе.
pub struct PlateItem {
    /// Путь к исходному `part.json`.
    pub path: PathBuf,
    /// Уникальное имя на плите (дубликаты получают суффикс `_2`, `_3`, …).
    pub name: String,
    /// Построенное тело детали.
    pub solid: Solid,
    /// Сетка для вьюпорта (тесселяция детали).
    pub mesh: MeshData,
    /// Габариты готовой детали `[X, Y, Z]`, мм.
    pub size: [f64; 3],
    /// Объём тела, мм³.
    pub volume: f64,
    /// Позиция на столе после автораскладки (`None` — ещё не разложена).
    pub placement: Option<Placement>,
}

impl PlateItem {
    /// Габарит детали с учётом поворота: `(ширина по X, глубина по Y)`, мм.
    pub fn placed_size(&self) -> (f64, f64) {
        match self.placement {
            Some(p) if p.rotated => (self.size[1], self.size[0]),
            _ => (self.size[0], self.size[1]),
        }
    }
}

/// Состояние плиты: детали на столе.
pub(crate) struct PlateState {
    items: Vec<PlateItem>,
}
impl QcApp {
    // ---- плита: несколько деталей на столе ----

    /// Число деталей на плите.
    pub fn plate_len(&self) -> usize {
        self.plate.as_ref().map_or(0, |plate| plate.items.len())
    }

    /// Детали плиты (пустой срез, если плита не используется).
    pub fn plate_items(&self) -> &[PlateItem] {
        self.plate
            .as_ref()
            .map_or(&[], |plate| plate.items.as_slice())
    }

    /// Размер стола плиты `(X, Y)`, мм.
    pub fn plate_bed(&self) -> (f64, f64) {
        self.plate_bed
    }

    /// Задаёт размер стола плиты `(X, Y)`, мм.
    pub fn plate_set_bed(&mut self, bed: (f64, f64)) {
        if bed != self.plate_bed
            && bed.0.is_finite()
            && bed.1.is_finite()
            && bed.0 > 0.0
            && bed.1 > 0.0
        {
            self.plate_bed = bed;
            self.plate_settings_changed();
        }
    }

    /// Зазор между деталями на плите, мм.
    pub fn plate_gap(&self) -> f64 {
        self.plate_gap
    }

    /// Задаёт зазор между деталями на плите, мм.
    pub fn plate_set_gap(&mut self, gap: f64) {
        if gap != self.plate_gap && gap.is_finite() && gap >= 0.0 {
            self.plate_gap = gap;
            self.plate_settings_changed();
        }
    }

    pub(super) fn plate_settings_changed(&mut self) {
        if self.plate_len() > 0 {
            // В том числе при ошибке: скрываем недействительные координаты.
            let _ = self.plate_auto_layout();
        }
    }

    /// Строка статуса/ошибки окна «Плита» после последнего действия.
    pub fn plate_message(&self) -> Option<&str> {
        self.plate_message.as_deref()
    }

    /// Сводная сетка плиты для вьюпорта (если есть детали).
    pub fn plate_mesh(&self) -> Option<&MeshData> {
        self.plate_mesh.as_ref()
    }

    /// Габарит плиты в координатах стола: `(min, max)` по X/Y/Z, мм.
    pub fn plate_bounds(&self) -> Option<([f64; 3], [f64; 3])> {
        let plate = self.plate.as_ref()?;
        if plate.items.is_empty() {
            return None;
        }
        let mut min = [f64::INFINITY; 3];
        let mut max = [f64::NEG_INFINITY; 3];
        for item in &plate.items {
            let placement = item.placement?;
            let (width, depth) = item.placed_size();
            min[0] = min[0].min(placement.x);
            min[1] = min[1].min(placement.y);
            min[2] = min[2].min(0.0);
            max[0] = max[0].max(placement.x + width);
            max[1] = max[1].max(placement.y + depth);
            max[2] = max[2].max(item.size[2]);
        }
        Some((min, max))
    }

    /// Добавляет деталь из `part.json` на плиту.
    ///
    /// # Errors
    /// Ошибка чтения/построения детали или тесселяции (текст для окна «Плита»).
    pub fn plate_add(&mut self, path: &Path) -> Result<(), String> {
        let item = self.prepare_plate_item(path, &[])?;
        let size = item.size;
        let name = item.name.clone();
        self.plate
            .get_or_insert(PlateState { items: Vec::new() })
            .items
            .push(item);
        self.plate_message = Some(format!(
            "Добавлено: {name} ({:.1}×{:.1}×{:.1} мм)",
            size[0], size[1], size[2]
        ));
        self.relayout_after_edit();
        Ok(())
    }

    fn prepare_plate_item(&self, path: &Path, staged: &[PlateItem]) -> Result<PlateItem, String> {
        let part = Part::from_file(path).map_err(|err| err.to_string())?;
        let solid = part.evaluate().map_err(|err| err.to_string())?;
        let [min, max] = solid.bounding_box();
        let size = [max.x - min.x, max.y - min.y, max.z - min.z];
        let stats = ModelStats::from_solid(&solid);
        let mesh = MeshData::from_solid(&solid, stats.tolerance).map_err(|err| err.to_string())?;
        let volume = solid.volume();
        let base_name = if part.name.trim().is_empty() {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("part")
                .to_string()
        } else {
            part.name.clone()
        };
        let mut name = base_name.clone();
        let mut suffix = 2;
        while self
            .plate_items()
            .iter()
            .chain(staged)
            .any(|item| item.name == name)
        {
            name = format!("{base_name}_{suffix}");
            suffix += 1;
        }
        Ok(PlateItem {
            path: path.to_path_buf(),
            name,
            solid,
            mesh,
            size,
            volume,
            placement: None,
        })
    }

    /// Добавляет все части шаблона или оставляет прежнюю раскладку.
    pub(super) fn plate_add_template_parts(
        &mut self,
        id: &str,
        paths: &[PathBuf],
    ) -> Result<(), String> {
        // Готовим сразу весь набор. Пока не проверены все тела и их
        // совместная раскладка, не меняем ни плиту, ни сетку, ни камеру.
        let mut staged = Vec::with_capacity(paths.len());
        for path in paths {
            staged.push(self.prepare_plate_item(path, &staged)?);
        }
        let placements = self.plate_placements(&staged)?;
        self.plate
            .get_or_insert(PlateState { items: Vec::new() })
            .items
            .extend(staged);
        self.set_plate_placements(&placements);
        self.refresh_plate_mesh();
        self.plate_message = Some(format!("Добавлен шаблон «{id}»: {} деталей", paths.len()));
        Ok(())
    }

    fn relayout_after_edit(&mut self) {
        if let Err(err) = self.layout_plate() {
            self.plate_message = Some(format!("Ошибка: {err}"));
        }
        self.refresh_plate_mesh();
    }

    /// Убирает деталь с плиты по индексу (0-based).
    ///
    /// # Errors
    /// Плита пуста или индекса нет.
    pub fn plate_remove(&mut self, index: usize) -> Result<(), String> {
        let Some(plate) = self.plate.as_mut() else {
            return Err("плита пуста".to_string());
        };
        if index >= plate.items.len() {
            return Err(format!("нет детали с номером {}", index + 1));
        }
        let removed = plate.items.remove(index);
        if plate.items.is_empty() {
            self.plate = None;
            self.plate_mesh = None;
            self.plate_message = Some(format!("Убрано: {}; плита пуста", removed.name));
            self.dirty = true;
            if let Some(stats) = self.stats {
                self.camera.fit(stats.bbox);
            }
            return Ok(());
        }
        self.plate_message = Some(format!(
            "Убрано: {}; осталось {}",
            removed.name,
            self.plate_len()
        ));
        self.relayout_after_edit();
        Ok(())
    }

    /// Очищает плиту (вьюпорт возвращается к текущей детали).
    pub fn plate_clear(&mut self) {
        self.plate = None;
        self.plate_mesh = None;
        self.plate_message = Some("Плита очищена".to_string());
        self.dirty = true;
        if let Some(stats) = self.stats {
            self.camera.fit(stats.bbox);
        }
    }

    /// Раскладывает детали плиты полками ([`pack_plate`]) на столе `plate_bed`
    /// с зазором `plate_gap`.
    fn layout_plate(&mut self) -> Result<(), String> {
        let result = self.plate_placements(&[]);
        // При неудаче не показываем позиции от старого стола и зазора.
        self.set_plate_placements(result.as_deref().unwrap_or_default());
        result.map(|_| ())
    }

    fn plate_placements(&self, staged: &[PlateItem]) -> Result<Vec<Placement>, String> {
        let items: Vec<PackItem> = self
            .plate_items()
            .iter()
            .chain(staged)
            .map(|item| PackItem::new(item.name.clone(), item.size[0], item.size[1], item.size[2]))
            .collect();
        pack_plate(&items, self.plate_bed, self.plate_gap)
    }

    fn set_plate_placements(&mut self, placements: &[Placement]) {
        if let Some(plate) = self.plate.as_mut() {
            for (index, item) in plate.items.iter_mut().enumerate() {
                item.placement = placements.get(index).copied();
            }
        }
    }

    /// Габарит для вписывания камеры: плита (если активна) или текущая деталь.
    pub(crate) fn active_camera_bbox(&self) -> Option<([f32; 3], [f32; 3])> {
        if self.plate_mesh.is_some()
            && let Some((min, max)) = self.plate_bounds()
        {
            return Some((
                [min[0] as f32, min[1] as f32, min[2] as f32],
                [max[0] as f32, max[1] as f32, max[2] as f32],
            ));
        }
        self.stats.map(|stats| stats.bbox)
    }

    /// Пересобирает сводную сетку плиты и вписывает камеру в её габарит.
    fn refresh_plate_mesh(&mut self) {
        self.plate_mesh = self
            .plate
            .as_ref()
            .and_then(|plate| combined_plate_mesh(&plate.items));
        if let Some((min, max)) = self.plate_bounds() {
            self.camera.fit((
                [min[0] as f32, min[1] as f32, min[2] as f32],
                [max[0] as f32, max[1] as f32, max[2] as f32],
            ));
        }
        self.dirty = true;
    }

    /// Автоматически раскладывает детали плиты на столе.
    ///
    /// # Errors
    /// [`pack_plate`] вернул ошибку (деталь больше стола или набор не влезает).
    pub fn plate_auto_layout(&mut self) -> Result<(), String> {
        let result = self.layout_plate();
        self.refresh_plate_mesh();
        match &result {
            Ok(()) => {
                self.plate_message = Some(format!(
                    "Разложено: {} дет. на столе {:.0}×{:.0} мм, зазор {:.1} мм",
                    self.plate_len(),
                    self.plate_bed.0,
                    self.plate_bed.1,
                    self.plate_gap
                ));
            }
            Err(err) => self.plate_message = Some(format!("Ошибка: {err}")),
        }
        result
    }

    /// Экспортирует плиту в 3MF по текущей раскладке (с проверкой стола).
    ///
    /// # Errors
    /// Плита пуста, раскладка не влезает в стол или ошибка записи 3MF.
    pub fn plate_export_3mf(&mut self, path: &Path) -> Result<crate::threemf::PlateStats, String> {
        if self.plate_len() == 0 {
            let message = "плита пуста — добавьте хотя бы одну деталь".to_string();
            self.plate_message = Some(format!("Ошибка: {message}"));
            return Err(message);
        }
        if self
            .plate_items()
            .iter()
            .any(|item| atomic::same_path(&item.path, path))
            || self
                .part_path
                .as_deref()
                .is_some_and(|src| atomic::same_path(src, path))
        {
            let message = "файл 3MF совпадает с исходной деталью".to_string();
            self.plate_message = Some(format!("Ошибка: {message}"));
            return Err(message);
        }
        if self
            .plate_items()
            .iter()
            .any(|item| item.placement.is_none())
        {
            self.plate_auto_layout()?;
        }
        let outcome = {
            let Some(plate) = self.plate.as_ref() else {
                let message = "плита пуста — добавьте хотя бы одну деталь".to_string();
                self.plate_message = Some(format!("Ошибка: {message}"));
                return Err(message);
            };
            let items: Vec<(&str, &Solid)> = plate
                .items
                .iter()
                .map(|item| (item.name.as_str(), &item.solid))
                .collect();
            let offsets: Vec<Placement> = plate
                .items
                .iter()
                .map(|item| item.placement)
                .collect::<Option<_>>()
                .ok_or_else(|| "не все детали разложены".to_string())?;
            let max_height = plate
                .items
                .iter()
                .map(|item| item.size[2])
                .fold(0.0_f64, f64::max)
                .max(1.0);
            let bed = [self.plate_bed.0, self.plate_bed.1, max_height];
            crate::threemf::export_3mf_meshes_placed(
                &items,
                &offsets,
                path,
                DEFAULT_TESSELLATION,
                true,
                Some(bed),
            )
        };
        match outcome {
            Ok(stats) if stats.written => {
                self.plate_message = Some(format!(
                    "3MF плиты записан: {} — {} байт, {} объектов",
                    path.display(),
                    stats.bytes,
                    stats.objects
                ));
                Ok(stats)
            }
            Ok(_) => {
                let message = format!(
                    "плита не помещается в стол {:.0}×{:.0} мм",
                    self.plate_bed.0, self.plate_bed.1
                );
                self.plate_message = Some(format!("Ошибка: {message}"));
                Err(message)
            }
            Err(err) => {
                let message = err.to_string();
                self.plate_message = Some(format!("Ошибка: {message}"));
                Err(message)
            }
        }
    }
}

/// Стол плиты по умолчанию: `bed` из `slicer.json` (`"250x210x210"` → `(250, 210)`),
/// иначе [`DEFAULT_PLATE_BED`].
pub(crate) fn plate_default_bed() -> (f64, f64) {
    if let Some(text) = slicer::load_config().bed.as_deref()
        && let Some(bed) = parse_plate_bed_xy(text)
    {
        return bed;
    }
    DEFAULT_PLATE_BED
}

/// Разбирает `"XxYxZ"`/`"XxY"` в `(X, Y)`; нечисловое/неположительное — `None`.
fn parse_plate_bed_xy(text: &str) -> Option<(f64, f64)> {
    let mut parts = text.split(['x', 'X', '*']).map(str::trim);
    let x: f64 = parts.next()?.parse().ok()?;
    let y: f64 = parts.next()?.parse().ok()?;
    if !x.is_finite() || !y.is_finite() || x <= 0.0 || y <= 0.0 {
        return None;
    }
    Some((x, y))
}

/// Собирает сводную сетку плиты: все детали со сдвигом `(x, y)` и поворотом
/// на 90° вокруг Z. Нормали поворачиваются так же, как вершины.
fn combined_plate_mesh(items: &[PlateItem]) -> Option<MeshData> {
    let mut positions: Vec<[f32; 3]> = Vec::new();
    let mut normals: Vec<[f32; 3]> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    for item in items {
        let placement = item.placement?;
        let mesh = &item.mesh;
        if mesh.positions.is_empty() || mesh.indices.is_empty() {
            continue;
        }
        // Как и при экспорте 3MF, ставим каждую деталь на стол по Z.
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut min_z = f32::INFINITY;
        for p in &mesh.positions {
            min_z = min_z.min(p[2]);
            let (rx, ry) = if placement.rotated {
                (-p[1], p[0])
            } else {
                (p[0], p[1])
            };
            min_x = min_x.min(rx);
            min_y = min_y.min(ry);
        }
        let tx = placement.x as f32 - min_x;
        let ty = placement.y as f32 - min_y;
        let base = positions.len() as u32;
        for p in &mesh.positions {
            let (rx, ry) = if placement.rotated {
                (-p[1], p[0])
            } else {
                (p[0], p[1])
            };
            positions.push([rx + tx, ry + ty, p[2] - min_z]);
        }
        if mesh.normals.len() == mesh.positions.len() {
            for n in &mesh.normals {
                let (nx, ny) = if placement.rotated {
                    (-n[1], n[0])
                } else {
                    (n[0], n[1])
                };
                normals.push([nx, ny, n[2]]);
            }
        } else {
            for _ in 0..mesh.positions.len() {
                normals.push([0.0, 0.0, 1.0]);
            }
        }
        for &index in &mesh.indices {
            indices.push(base + index);
        }
    }
    if indices.len() < 3 || positions.is_empty() {
        return None;
    }
    Some(MeshData {
        positions,
        normals,
        indices,
    })
}
