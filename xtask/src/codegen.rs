//! Runtime decoder, encoder, and tag-dispatch generation for the contract.
//!
//! The type declarations in the generated TypeScript and Swift files still
//! come from `typeshare-core`. This module derives the runtime layer from the
//! same parsed contract model: field names, types, serde tags, enum values,
//! and optional null-encoding semantics. No wire schema is duplicated here.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use typeshare_core::parser::ParsedData;
use typeshare_core::rust_types::{RustEnum, RustEnumVariant, RustType, SpecialRustType};

use crate::Error;

#[derive(Debug, Clone)]
struct FieldModel {
    wire_name: String,
    original_name: String,
    ty: RustType,
    optional: bool,
    skip_when_none: bool,
}

#[derive(Debug, Clone)]
struct StructModel {
    name: String,
    fields: Vec<FieldModel>,
}

#[derive(Debug, Clone)]
struct UnitEnumVariantModel {
    original_name: String,
    wire_value: String,
}

#[derive(Debug, Clone)]
struct UnitEnumModel {
    name: String,
    variants: Vec<UnitEnumVariantModel>,
}

#[derive(Debug, Clone)]
enum AlgebraicVariantModel {
    Unit {
        wire_tag: String,
    },
    Tuple {
        wire_tag: String,
        ty: RustType,
    },
    AnonymousStruct {
        wire_tag: String,
        fields: Vec<FieldModel>,
    },
}

#[derive(Debug, Clone)]
struct AlgebraicEnumModel {
    name: String,
    tag_key: String,
    content_key: String,
    variants: Vec<AlgebraicVariantModel>,
}

#[derive(Debug, Clone)]
struct FrameModel {
    wire_value: String,
    type_name: String,
    kind_field: String,
}

#[derive(Debug, Clone)]
struct EventModel {
    event_type: String,
    type_name: String,
    case_name: String,
}

#[derive(Debug, Clone)]
struct ErrorFieldNames {
    code: String,
    message: String,
    retryable: String,
    request_id: String,
}

#[derive(Debug, Clone)]
pub(crate) struct RuntimeModel {
    structs: BTreeMap<String, StructModel>,
    unit_enums: BTreeMap<String, UnitEnumModel>,
    algebraic_enums: BTreeMap<String, AlgebraicEnumModel>,
    aliases: BTreeMap<String, RustType>,
    server_frames: Vec<FrameModel>,
    client_frames: Vec<FrameModel>,
    events: Vec<EventModel>,
}

impl RuntimeModel {
    fn simple_type_name(ty: &RustType) -> Option<&str> {
        match ty {
            RustType::Simple { id } => Some(id.as_str()),
            _ => None,
        }
    }

    fn option_inner(ty: &RustType) -> Option<&RustType> {
        match ty {
            RustType::Special(SpecialRustType::Option(inner)) => Some(inner.as_ref()),
            _ => None,
        }
    }

    fn error_field_names(&self) -> Option<ErrorFieldNames> {
        let body = self.structs.get("ErrorBody")?;
        let mut code = None;
        let mut message = None;
        let mut retryable = None;
        let mut request_id = None;
        for field in &body.fields {
            match &field.ty {
                RustType::Simple { id } if id == "ErrorCode" => {
                    code = Some(field.wire_name.clone())
                }
                RustType::Special(SpecialRustType::String) if !field.optional => {
                    message = Some(field.wire_name.clone());
                }
                RustType::Special(SpecialRustType::Bool) => {
                    retryable = Some(field.wire_name.clone());
                }
                RustType::Special(SpecialRustType::Option(inner))
                    if matches!(inner.as_ref(), RustType::Special(SpecialRustType::String)) =>
                {
                    request_id = Some(field.wire_name.clone());
                }
                _ => {}
            }
        }
        Some(ErrorFieldNames {
            code: code?,
            message: message?,
            retryable: retryable?,
            request_id: request_id?,
        })
    }

    fn event_type_field(&self) -> String {
        if let Some(event) = self.structs.get("Event") {
            if let Some(field) = event.fields.iter().find(|field| field.wire_name == "type") {
                return field.wire_name.clone();
            }
            if let Some(field) = event
                .fields
                .iter()
                .find(|field| field.original_name == "event_type")
            {
                return field.wire_name.clone();
            }
        }
        "type".to_string()
    }

    fn frame_field_with_type(&self, frame: &FrameModel, type_name: &str) -> Option<String> {
        let structure = self.structs.get(&frame.type_name)?;
        structure
            .fields
            .iter()
            .find(|field| Self::simple_type_name(&field.ty) == Some(type_name))
            .map(|field| field.wire_name.clone())
    }

    fn is_event_frame(&self, frame: &FrameModel) -> bool {
        frame.wire_value == "event"
            && self.structs.contains_key("Event")
            && self.frame_field_with_type(frame, "Event").is_some()
    }

    fn is_error_frame(&self, frame: &FrameModel) -> bool {
        frame.wire_value == "error"
            && self.structs.contains_key("ErrorBody")
            && self.unit_enums.contains_key("ErrorCode")
            && self.frame_field_with_type(frame, "ErrorBody").is_some()
    }
}

pub(crate) fn build_runtime(parsed: &ParsedData, sources: &[String]) -> RuntimeModel {
    let metadata = collect_field_metadata(sources);

    let mut structs = BTreeMap::new();
    for structure in &parsed.structs {
        let name = structure.id.original.clone();
        let fields = structure
            .fields
            .iter()
            .map(|field| {
                let optional = RuntimeModel::option_inner(&field.ty).is_some();
                let skip_when_none = metadata
                    .get(&(name.clone(), field.id.original.clone()))
                    .copied()
                    .unwrap_or(false);
                FieldModel {
                    wire_name: field.id.renamed.clone(),
                    original_name: field.id.original.clone(),
                    ty: field.ty.clone(),
                    optional,
                    skip_when_none,
                }
            })
            .collect();
        structs.insert(name.clone(), StructModel { name, fields });
    }

    let mut unit_enums = BTreeMap::new();
    let mut algebraic_enums = BTreeMap::new();
    for enumeration in &parsed.enums {
        match enumeration {
            RustEnum::Unit(shared) => {
                let name = shared.id.original.clone();
                let variants = shared
                    .variants
                    .iter()
                    .map(|variant| {
                        let shared = variant.shared();
                        UnitEnumVariantModel {
                            original_name: shared.id.original.clone(),
                            wire_value: shared.id.renamed.clone(),
                        }
                    })
                    .collect();
                unit_enums.insert(name.clone(), UnitEnumModel { name, variants });
            }
            RustEnum::Algebraic {
                tag_key,
                content_key,
                shared,
            } => {
                let name = shared.id.original.clone();
                let variants = shared
                    .variants
                    .iter()
                    .map(|variant| match variant {
                        RustEnumVariant::Unit(variant_shared) => AlgebraicVariantModel::Unit {
                            wire_tag: variant_shared.id.renamed.clone(),
                        },
                        RustEnumVariant::Tuple { ty, shared } => AlgebraicVariantModel::Tuple {
                            wire_tag: shared.id.renamed.clone(),
                            ty: ty.clone(),
                        },
                        RustEnumVariant::AnonymousStruct { fields, shared } => {
                            let fields = fields
                                .iter()
                                .map(|field| {
                                    let optional = RuntimeModel::option_inner(&field.ty).is_some();
                                    let skip_when_none = metadata
                                        .get(&(name.clone(), field.id.original.clone()))
                                        .copied()
                                        .unwrap_or(false);
                                    FieldModel {
                                        wire_name: field.id.renamed.clone(),
                                        original_name: field.id.original.clone(),
                                        ty: field.ty.clone(),
                                        optional,
                                        skip_when_none,
                                    }
                                })
                                .collect();
                            AlgebraicVariantModel::AnonymousStruct {
                                wire_tag: shared.id.renamed.clone(),
                                fields,
                            }
                        }
                    })
                    .collect();
                algebraic_enums.insert(
                    name.clone(),
                    AlgebraicEnumModel {
                        name,
                        tag_key: tag_key.clone(),
                        content_key: content_key.clone(),
                        variants,
                    },
                );
            }
        }
    }

    let aliases = parsed
        .aliases
        .iter()
        .map(|alias| (alias.id.original.clone(), alias.r#type.clone()))
        .collect();

    let server_frames = derive_frames(&structs, &unit_enums, "ServerFrameKind");
    let client_frames = derive_frames(&structs, &unit_enums, "ClientFrameKind");

    let mut events = Vec::new();
    for structure in structs.values() {
        if structure.name == "Event" || !structure.name.ends_with("Event") {
            continue;
        }
        let has_type = structure
            .fields
            .iter()
            .any(|field| field.wire_name == "type");
        if !has_type {
            continue;
        }
        let prefix = &structure.name[..structure.name.len() - "Event".len()];
        if prefix.is_empty() {
            continue;
        }
        events.push(EventModel {
            event_type: to_snake_case(prefix),
            type_name: structure.name.clone(),
            case_name: lower_camel(prefix),
        });
    }
    events.sort_by(|left, right| left.event_type.cmp(&right.event_type));

    RuntimeModel {
        structs,
        unit_enums,
        algebraic_enums,
        aliases,
        server_frames,
        client_frames,
        events,
    }
}

fn derive_frames(
    structs: &BTreeMap<String, StructModel>,
    unit_enums: &BTreeMap<String, UnitEnumModel>,
    enum_name: &str,
) -> Vec<FrameModel> {
    let Some(kind_enum) = unit_enums.get(enum_name) else {
        return Vec::new();
    };
    let mut frames = Vec::new();
    for variant in &kind_enum.variants {
        for structure in structs.values() {
            let Some(base) = structure.name.strip_suffix("Frame") else {
                continue;
            };
            if base != variant.original_name {
                continue;
            }
            let Some(kind_field) = structure
                .fields
                .iter()
                .find(|field| RuntimeModel::simple_type_name(&field.ty) == Some(enum_name))
            else {
                continue;
            };
            frames.push(FrameModel {
                wire_value: variant.wire_value.clone(),
                type_name: structure.name.clone(),
                kind_field: kind_field.wire_name.clone(),
            });
        }
    }
    frames.sort_by(|left, right| left.wire_value.cmp(&right.wire_value));
    frames
}

fn collect_field_metadata(sources: &[String]) -> BTreeMap<(String, String), bool> {
    let mut metadata = BTreeMap::new();
    for source in sources {
        let mut current_struct: Option<String> = None;
        let mut pending_attributes = String::new();
        for raw_line in source.lines() {
            let line = raw_line.trim();
            if current_struct.is_none() {
                if let Some(name) = parse_struct_name(line) {
                    if line.contains('{') && !line.contains('}') {
                        current_struct = Some(name);
                        pending_attributes.clear();
                    }
                    continue;
                }
                continue;
            }
            if line.starts_with('}') {
                current_struct = None;
                pending_attributes.clear();
                continue;
            }
            if line.starts_with("#[") {
                pending_attributes.push_str(line);
                pending_attributes.push('\n');
                continue;
            }
            let field_line = line.strip_prefix("pub ").unwrap_or(line);
            if let Some((name, _)) = field_line.split_once(':') {
                let name = name.trim();
                if is_identifier(name) {
                    if let Some(struct_name) = &current_struct {
                        metadata.insert(
                            (struct_name.clone(), name.to_string()),
                            pending_attributes.contains("skip_serializing_if"),
                        );
                    }
                    pending_attributes.clear();
                }
            }
        }
    }
    metadata
}

fn parse_struct_name(line: &str) -> Option<String> {
    let rest = line
        .strip_prefix("pub struct ")
        .or_else(|| line.strip_prefix("struct "))?;
    let name: String = rest
        .chars()
        .take_while(|character| character.is_ascii_alphanumeric() || *character == '_')
        .collect();
    if name.is_empty() { None } else { Some(name) }
}

fn is_identifier(value: &str) -> bool {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

fn to_snake_case(value: &str) -> String {
    let mut result = String::new();
    for (index, character) in value.char_indices() {
        if index > 0 && character.is_ascii_uppercase() {
            result.push('_');
        }
        result.push(character.to_ascii_lowercase());
    }
    result
}

fn to_screaming_snake_case(value: &str) -> String {
    to_snake_case(value).to_ascii_uppercase()
}

fn lower_camel(value: &str) -> String {
    let mut chars = value.chars();
    match chars.next() {
        Some(first) => {
            let mut result = first.to_ascii_lowercase().to_string();
            result.push_str(chars.as_str());
            result
        }
        None => String::new(),
    }
}

fn escape_js_string(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

fn js_literal(value: &str) -> String {
    format!("\"{}\"", escape_js_string(value))
}

fn swift_string_literal(value: &str) -> String {
    format!("\"{}\"", escape_js_string(value))
}

fn unsupported(language: &'static str, message: impl Into<String>) -> Error {
    Error::Generate {
        language,
        source: std::io::Error::other(message.into()),
    }
}

fn ts_decode_expr(
    model: &RuntimeModel,
    ty: &RustType,
    value: &str,
    path: &str,
) -> Result<String, Error> {
    match ty {
        RustType::Special(special) => match special {
            SpecialRustType::String | SpecialRustType::DateTime | SpecialRustType::Char => {
                Ok(format!("expectString({value}, {path})"))
            }
            SpecialRustType::Bool => Ok(format!("expectBoolean({value}, {path})")),
            SpecialRustType::U53 => Ok(format!("expectU53({value}, {path})")),
            SpecialRustType::I8
            | SpecialRustType::I16
            | SpecialRustType::I32
            | SpecialRustType::I54
            | SpecialRustType::I64
            | SpecialRustType::U8
            | SpecialRustType::U16
            | SpecialRustType::U32
            | SpecialRustType::U64
            | SpecialRustType::F32
            | SpecialRustType::F64
            | SpecialRustType::ISize
            | SpecialRustType::USize => Ok(format!("expectNumber({value}, {path})")),
            SpecialRustType::Option(inner) => Ok(format!(
                "({value} === undefined || {value} === null ? null : {})",
                ts_decode_expr(model, inner, value, path)?
            )),
            SpecialRustType::Vec(inner)
            | SpecialRustType::Array(inner, _)
            | SpecialRustType::Slice(inner) => {
                let inner_path = format!("indexPath({path}, index)");
                Ok(format!(
                    "expectArray({value}, {path}).map((item, index) => {})",
                    ts_decode_expr(model, inner, "item", &inner_path)?
                ))
            }
            SpecialRustType::HashMap(_, _) => Err(unsupported(
                "TypeScript",
                "non-string map fields are not part of the wire contract",
            )),
            SpecialRustType::Unit => Ok(format!("expectNull({value}, {path})")),
        },
        RustType::Simple { id } => {
            if let Some(alias_ty) = model.aliases.get(id) {
                return ts_decode_expr(model, alias_ty, value, path);
            }
            if model.unit_enums.contains_key(id)
                || model.structs.contains_key(id)
                || model.algebraic_enums.contains_key(id)
            {
                return Ok(format!("decode{id}Value({value}, {path})"));
            }
            Err(unsupported(
                "TypeScript",
                format!("unknown contract type `{id}`"),
            ))
        }
        RustType::Generic { id, .. } => Err(unsupported(
            "TypeScript",
            format!("generic contract type `{id}` is not supported"),
        )),
    }
}

fn ts_decl_type(ty: &RustType) -> Result<String, Error> {
    match ty {
        RustType::Special(special) => match special {
            SpecialRustType::String | SpecialRustType::DateTime | SpecialRustType::Char => {
                Ok("string".to_string())
            }
            SpecialRustType::Bool => Ok("boolean".to_string()),
            SpecialRustType::I8
            | SpecialRustType::I16
            | SpecialRustType::I32
            | SpecialRustType::I54
            | SpecialRustType::I64
            | SpecialRustType::U8
            | SpecialRustType::U16
            | SpecialRustType::U32
            | SpecialRustType::U64
            | SpecialRustType::U53
            | SpecialRustType::F32
            | SpecialRustType::F64
            | SpecialRustType::ISize
            | SpecialRustType::USize => Ok("number".to_string()),
            SpecialRustType::Option(inner) => Ok(format!("{} | null", ts_decl_type(inner)?)),
            SpecialRustType::Vec(inner) => Ok(format!("{}[]", ts_decl_type(inner)?)),
            SpecialRustType::Array(inner, _) | SpecialRustType::Slice(inner) => {
                Ok(format!("{}[]", ts_decl_type(inner)?))
            }
            SpecialRustType::HashMap(key, value) => {
                if matches!(key.as_ref(), RustType::Special(SpecialRustType::String)) {
                    Ok(format!("Record<string, {}>", ts_decl_type(value)?))
                } else {
                    Err(unsupported(
                        "TypeScript",
                        "non-string map keys are not part of the wire contract",
                    ))
                }
            }
            SpecialRustType::Unit => Ok("null".to_string()),
        },
        RustType::Simple { id } => Ok(id.clone()),
        RustType::Generic { id, .. } => Err(unsupported(
            "TypeScript",
            format!("generic contract type `{id}` is not supported"),
        )),
    }
}

fn ts_helpers(out: &mut String) {
    out.push_str(
        r#"export class ContractDecodeError extends Error {
	constructor(message: string) {
		super(message);
		this.name = "ContractDecodeError";
	}
}

function errorMessage(error: unknown): string {
	return error instanceof Error ? error.message : String(error);
}

function parseJsonInput(input: unknown): unknown {
	if (typeof input === "string") {
		try {
			return JSON.parse(input);
		} catch (error) {
			throw new ContractDecodeError(`invalid JSON: ${errorMessage(error)}`);
		}
	}
	return input;
}

function expectRecord(value: unknown, path: string): Record<string, unknown> {
	if (typeof value !== "object" || value === null || Array.isArray(value)) {
		throw new ContractDecodeError(`${path}: expected object`);
	}
	return value as Record<string, unknown>;
}

function expectArray(value: unknown, path: string): unknown[] {
	if (!Array.isArray(value)) {
		throw new ContractDecodeError(`${path}: expected array`);
	}
	return value;
}

function expectString(value: unknown, path: string): string {
	if (typeof value !== "string") {
		throw new ContractDecodeError(`${path}: expected string`);
	}
	return value;
}

function expectBoolean(value: unknown, path: string): boolean {
	if (typeof value !== "boolean") {
		throw new ContractDecodeError(`${path}: expected boolean`);
	}
	return value;
}

function expectNumber(value: unknown, path: string): number {
	if (typeof value !== "number" || !Number.isFinite(value)) {
		throw new ContractDecodeError(`${path}: expected number`);
	}
	return value;
}

function expectU53(value: unknown, path: string): number {
	if (
		typeof value !== "number" ||
		!Number.isInteger(value) ||
		value < 0 ||
		value > Number.MAX_SAFE_INTEGER
	) {
		throw new ContractDecodeError(`${path}: expected unsigned 53-bit integer`);
	}
	return value;
}

function expectNull(value: unknown, path: string): null {
	if (value !== null) {
		throw new ContractDecodeError(`${path}: expected null`);
	}
	return null;
}

function fieldPath(path: string, field: string): string {
	return path + "." + field;
}

function indexPath(path: string, index: number): string {
	return path + "[" + String(index) + "]";
}

function canonicalize(value: unknown): unknown {
	if (Array.isArray(value)) {
		return value.map(canonicalize);
	}
	if (typeof value === "object" && value !== null) {
		const record = value as Record<string, unknown>;
		const result: Record<string, unknown> = {};
		for (const key of Object.keys(record).sort()) {
			const item = record[key];
			if (item !== undefined) {
				result[key] = canonicalize(item);
			}
		}
		return result;
	}
	return value;
}

function canonicalJson(value: unknown): string {
	const encoded = JSON.stringify(canonicalize(value));
	if (encoded === undefined) {
		throw new ContractDecodeError("cannot encode undefined");
	}
	return encoded;
}

"#,
    );
}

fn ts_unit_enum(out: &mut String, enumeration: &UnitEnumModel) {
    let name = &enumeration.name;
    let values_const = format!("{}_WIRE_VALUES", to_screaming_snake_case(name));
    let values = enumeration
        .variants
        .iter()
        .map(|variant| js_literal(&variant.wire_value))
        .collect::<Vec<_>>()
        .join(", ");
    let _ = writeln!(
        out,
        "const {values_const}: ReadonlySet<string> = new Set([{values}]);\n"
    );
    let _ = writeln!(
        out,
        "function decode{name}Value(input: unknown, path: string): {name} {{\n\tconst value = expectString(input, path);\n\tif (!{values_const}.has(value)) {{\n\t\tthrow new ContractDecodeError(`${{path}}: unknown {name} value ${{JSON.stringify(value)}}`);\n\t}}\n\treturn value as {name};\n}}\n"
    );
    let _ = writeln!(
        out,
        "export function decode{name}(input: unknown): {name} {{\n\treturn decode{name}Value(parseJsonInput(input), \"{name}\");\n}}\n"
    );
    let _ = writeln!(
        out,
        "export function encode{name}(value: {name}): string {{\n\treturn canonicalJson(decode{name}Value(value, \"{name}\")) + \"\\n\";\n}}\n"
    );
}

fn ts_dispatcher(
    model: &RuntimeModel,
    ty: &RustType,
    value: &str,
    path: &str,
) -> Result<String, Error> {
    ts_decode_expr(model, ty, value, path)
}

fn ts_struct(out: &mut String, model: &RuntimeModel, structure: &StructModel) -> Result<(), Error> {
    let name = &structure.name;
    let _ = writeln!(
        out,
        "export function decode{name}(input: unknown): {name} {{\n\treturn decode{name}Value(parseJsonInput(input), \"{name}\");\n}}\n"
    );
    let _ = writeln!(
        out,
        "export function encode{name}(value: {name}): string {{\n\treturn canonicalJson(decode{name}Value(value, \"{name}\")) + \"\\n\";\n}}\n"
    );
    let _ = writeln!(
        out,
        "function decode{name}Value(input: unknown, path: string): {name} {{\n\tconst value = expectRecord(input, path);"
    );
    if structure.fields.is_empty() {
        out.push_str("\treturn {} as unknown as ");
        out.push_str(name);
        out.push_str(";\n}\n\n");
        return Ok(());
    }
    out.push_str("\tconst result: Record<string, unknown> = {};\n");
    for (index, field) in structure.fields.iter().enumerate() {
        let raw = format!("raw{index}");
        let wire = js_literal(&field.wire_name);
        let path_expr = format!("fieldPath(path, {wire})");
        let _ = writeln!(out, "\tconst {raw} = value[{wire}];");
        if field.optional {
            let inner = RuntimeModel::option_inner(&field.ty)
                .ok_or_else(|| unsupported("TypeScript", "optional field without inner type"))?;
            let decoded = ts_dispatcher(model, inner, &raw, &path_expr)?;
            if field.skip_when_none {
                let _ = writeln!(
                    out,
                    "\tif ({raw} !== undefined && {raw} !== null) {{\n\t\tresult[{wire}] = {decoded};\n\t}}"
                );
            } else {
                let _ = writeln!(
                    out,
                    "\tresult[{wire}] = {raw} === undefined || {raw} === null ? null : {decoded};"
                );
            }
        } else {
            let decoded = ts_dispatcher(model, &field.ty, &raw, &path_expr)?;
            let _ = writeln!(out, "\tresult[{wire}] = {decoded};");
        }
    }
    let _ = writeln!(out, "\treturn result as unknown as {name};\n}}\n");
    Ok(())
}

fn ts_alias(
    out: &mut String,
    model: &RuntimeModel,
    name: &str,
    ty: &RustType,
) -> Result<(), Error> {
    let decoded = ts_decode_expr(model, ty, "value", &format!("\"{name}\""))?;
    let _ = writeln!(
        out,
        "export function decode{name}(input: unknown): {name} {{\n\tconst value = parseJsonInput(input);\n\treturn {decoded};\n}}\n"
    );
    let _ = writeln!(
        out,
        "export function encode{name}(value: {name}): string {{\n\treturn canonicalJson(decode{name}(value)) + \"\\n\";\n}}\n"
    );
    Ok(())
}

fn ts_algebraic(
    out: &mut String,
    model: &RuntimeModel,
    enumeration: &AlgebraicEnumModel,
) -> Result<(), Error> {
    let name = &enumeration.name;
    let tag_key = js_literal(&enumeration.tag_key);
    let content_key = js_literal(&enumeration.content_key);
    let _ = writeln!(
        out,
        "export function decode{name}(input: unknown): {name} {{\n\treturn decode{name}Value(parseJsonInput(input), \"{name}\");\n}}\n"
    );
    let _ = writeln!(
        out,
        "export function encode{name}(value: {name}): string {{\n\treturn canonicalJson(decode{name}Value(value, \"{name}\")) + \"\\n\";\n}}\n"
    );
    let _ = writeln!(
        out,
        "function decode{name}Value(input: unknown, path: string): {name} {{\n\tconst value = expectRecord(input, path);\n\tconst tag = expectString(value[{tag_key}], fieldPath(path, {tag_key}));\n\tswitch (tag) {{"
    );
    for variant in &enumeration.variants {
        match variant {
            AlgebraicVariantModel::Unit { wire_tag } => {
                let tag_literal = js_literal(wire_tag);
                let _ = writeln!(
                    out,
                    "\t\tcase {tag_literal}:\n\t\t\treturn {{ {tag_key}: {tag_literal} }} as unknown as {name};"
                );
            }
            AlgebraicVariantModel::Tuple { wire_tag, ty, .. } => {
                let tag_literal = js_literal(wire_tag);
                let content_path = format!("fieldPath(path, {content_key})");
                let decoded =
                    ts_decode_expr(model, ty, &format!("value[{content_key}]"), &content_path)?;
                let _ = writeln!(
                    out,
                    "\t\tcase {tag_literal}: {{\n\t\t\tconst content = {decoded};\n\t\t\treturn {{ {tag_key}: {tag_literal}, {content_key}: content }} as unknown as {name};\n\t\t}}"
                );
            }
            AlgebraicVariantModel::AnonymousStruct {
                wire_tag, fields, ..
            } => {
                let tag_literal = js_literal(wire_tag);
                let content_path = format!("fieldPath(path, {content_key})");
                let _ = writeln!(
                    out,
                    "\t\tcase {tag_literal}: {{\n\t\t\tconst contentValue = expectRecord(value[{content_key}], {content_path});\n\t\t\tconst content: Record<string, unknown> = {{}};"
                );
                for (index, field) in fields.iter().enumerate() {
                    let raw = format!("raw{index}");
                    let wire = js_literal(&field.wire_name);
                    let field_path = format!("fieldPath({content_path}, {wire})");
                    let _ = writeln!(out, "\t\t\tconst {raw} = contentValue[{wire}];");
                    if field.optional {
                        let inner = RuntimeModel::option_inner(&field.ty).ok_or_else(|| {
                            unsupported("TypeScript", "optional field without inner type")
                        })?;
                        let decoded = ts_decode_expr(model, inner, &raw, &field_path)?;
                        if field.skip_when_none {
                            let _ = writeln!(
                                out,
                                "\t\t\tif ({raw} !== undefined && {raw} !== null) {{\n\t\t\t\tcontent[{wire}] = {decoded};\n\t\t\t}}"
                            );
                        } else {
                            let _ = writeln!(
                                out,
                                "\t\t\tcontent[{wire}] = {raw} === undefined || {raw} === null ? null : {decoded};"
                            );
                        }
                    } else {
                        let decoded = ts_decode_expr(model, &field.ty, &raw, &field_path)?;
                        let _ = writeln!(out, "\t\t\tcontent[{wire}] = {decoded};");
                    }
                }
                let _ = writeln!(
                    out,
                    "\t\t\treturn {{ {tag_key}: {tag_literal}, {content_key}: content }} as unknown as {name};\n\t\t}}"
                );
            }
        }
    }
    let _ = writeln!(
        out,
        "\t\tdefault:\n\t\t\tthrow new ContractDecodeError(`${{path}}: unknown {name} tag ${{JSON.stringify(tag)}}`);\n\t}}\n}}\n"
    );
    Ok(())
}

pub(crate) fn generate_ts_runtime(model: &RuntimeModel) -> Result<String, Error> {
    let mut out = String::new();
    out.push_str("\n// MARK: - Generated runtime decoders, encoders, and tag dispatch\n\n");
    ts_helpers(&mut out);

    for enumeration in model.unit_enums.values() {
        ts_unit_enum(&mut out, enumeration);
    }
    for (name, ty) in &model.aliases {
        ts_alias(&mut out, model, name, ty)?;
    }
    for structure in model.structs.values() {
        ts_struct(&mut out, model, structure)?;
    }
    for enumeration in model.algebraic_enums.values() {
        ts_algebraic(&mut out, model, enumeration)?;
    }

    ts_dispatch(&mut out, model)?;
    Ok(out)
}

fn ts_dispatch(out: &mut String, model: &RuntimeModel) -> Result<(), Error> {
    if !model.client_frames.is_empty() {
        ts_client_frame_dispatch(out, model)?;
    }

    let error_fields = model.error_field_names();
    let error_support = model.unit_enums.contains_key("ErrorCode") && error_fields.is_some();

    if let (true, Some(fields)) = (error_support, error_fields.as_ref()) {
        ts_generic_error_interface(out, model, fields)?;
        ts_error_dispatch(out, fields)?;
    }

    let event_support = model.structs.contains_key("Event") || !model.events.is_empty();
    if event_support {
        ts_event_dispatch(out, model)?;
    }

    if !model.server_frames.is_empty() {
        ts_server_frame_dispatch(out, model, error_support, event_support)?;
    }

    if let Some(command) = model.algebraic_enums.get("Command") {
        ts_command_dispatch(out, command, "Command", "command", "command")?;
    }
    if let Some(command_result) = model.algebraic_enums.get("CommandResult") {
        ts_command_dispatch(
            out,
            command_result,
            "CommandResult",
            "result",
            "commandResult",
        )?;
    }

    Ok(())
}

fn ts_generic_error_interface(
    out: &mut String,
    model: &RuntimeModel,
    fields: &ErrorFieldNames,
) -> Result<(), Error> {
    let body = model
        .structs
        .get("ErrorBody")
        .ok_or_else(|| unsupported("TypeScript", "ErrorBody missing"))?;
    out.push_str("export interface GenericErrorBody {\n");
    for field in &body.fields {
        let ty = if field.wire_name == fields.code {
            "string".to_string()
        } else if let Some(inner) = RuntimeModel::option_inner(&field.ty) {
            ts_decl_type(inner)?
        } else {
            ts_decl_type(&field.ty)?
        };
        if field.optional && field.skip_when_none {
            let _ = writeln!(out, "\t{}?: {};", field.wire_name, ty);
        } else if field.optional {
            let _ = writeln!(out, "\t{}: {} | null;", field.wire_name, ty);
        } else {
            let _ = writeln!(out, "\t{}: {};", field.wire_name, ty);
        }
    }
    out.push_str("}\n\n");
    Ok(())
}

fn ts_error_dispatch(out: &mut String, fields: &ErrorFieldNames) -> Result<(), Error> {
    let code = js_literal(&fields.code);
    let message = js_literal(&fields.message);
    let retryable = js_literal(&fields.retryable);
    let request_id = js_literal(&fields.request_id);
    out.push_str(
        "export type ErrorDispatchOutcome =\n\t| { kind: \"error\"; error: ErrorBody }\n\t| { kind: \"generic_error\"; error: GenericErrorBody }\n\t| { kind: \"snapshot_resync\"; reason: string };\n\n",
    );
    out.push_str(
        "export function dispatchError(input: unknown): ErrorDispatchOutcome {\n\tlet value: unknown;\n\ttry {\n\t\tvalue = parseJsonInput(input);\n\t} catch (error) {\n\t\treturn { kind: \"snapshot_resync\", reason: `invalid_error_json:${errorMessage(error)}` };\n\t}\n\tlet object: Record<string, unknown>;\n\ttry {\n\t\tobject = expectRecord(value, \"ErrorBody\");\n\t} catch (error) {\n\t\treturn { kind: \"snapshot_resync\", reason: `invalid_error_body:${errorMessage(error)}` };\n\t}\n\treturn dispatchErrorObject(object);\n}\n\n",
    );
    let _ = writeln!(
        out,
        "function dispatchErrorObject(object: Record<string, unknown>): ErrorDispatchOutcome {{\n\tlet code: string;\n\ttry {{\n\t\tcode = expectString(object[{code}], fieldPath(\"ErrorBody\", {code}));\n\t}} catch (error) {{\n\t\treturn {{ kind: \"snapshot_resync\", reason: `error_code_decode_failed:${{errorMessage(error)}}` }};\n\t}}\n\tif (ERROR_CODE_WIRE_VALUES.has(code)) {{\n\t\ttry {{\n\t\t\treturn {{ kind: \"error\", error: decodeErrorBodyValue(object, \"ErrorBody\") }};\n\t\t}} catch (error) {{\n\t\t\treturn {{ kind: \"snapshot_resync\", reason: `error_body_decode_failed:${{errorMessage(error)}}` }};\n\t\t}}\n\t}}\n\ttry {{\n\t\tconst message = expectString(object[{message}], fieldPath(\"ErrorBody\", {message}));\n\t\tconst retryable = expectBoolean(object[{retryable}], fieldPath(\"ErrorBody\", {retryable}));\n\t\tconst requestIdValue = object[{request_id}];\n\t\tlet requestId: string | undefined;\n\t\tif (requestIdValue !== undefined && requestIdValue !== null) {{\n\t\t\trequestId = expectString(requestIdValue, fieldPath(\"ErrorBody\", {request_id}));\n\t\t}}\n\t\tconst generic: GenericErrorBody = {{ code, message, retryable }};\n\t\tif (requestId !== undefined) {{\n\t\t\tgeneric.requestId = requestId;\n\t\t}}\n\t\treturn {{ kind: \"generic_error\", error: generic }};\n\t}} catch (error) {{\n\t\treturn {{ kind: \"snapshot_resync\", reason: `generic_error_decode_failed:${{errorMessage(error)}}` }};\n\t}}\n}}\n\n"
    );
    Ok(())
}

fn ts_event_dispatch(out: &mut String, model: &RuntimeModel) -> Result<(), Error> {
    let type_field = js_literal(&model.event_type_field());
    out.push_str("export type EventDispatchOutcome =\n");
    for event in &model.events {
        let event_type = js_literal(&event.event_type);
        let _ = writeln!(
            out,
            "\t| {{ kind: \"event\"; eventType: {event_type}; event: {} }}",
            event.type_name
        );
    }
    out.push_str("\t| { kind: \"snapshot_resync\"; reason: string };\n\n");
    let _ = writeln!(
        out,
        "export function dispatchEvent(input: unknown): EventDispatchOutcome {{\n\tlet value: unknown;\n\ttry {{\n\t\tvalue = parseJsonInput(input);\n\t}} catch (error) {{\n\t\treturn {{ kind: \"snapshot_resync\", reason: `invalid_event_json:${{errorMessage(error)}}` }};\n\t}}\n\tlet object: Record<string, unknown>;\n\ttry {{\n\t\tobject = expectRecord(value, \"Event\");\n\t}} catch (error) {{\n\t\treturn {{ kind: \"snapshot_resync\", reason: `invalid_event:${{errorMessage(error)}}` }};\n\t}}\n\tconst eventTypeValue = object[{type_field}];\n\tif (typeof eventTypeValue !== \"string\") {{\n\t\treturn {{ kind: \"snapshot_resync\", reason: \"missing_or_invalid_event_type\" }};\n\t}}\n\tswitch (eventTypeValue) {{"
    );
    for event in &model.events {
        let event_type = js_literal(&event.event_type);
        let type_name = &event.type_name;
        let _ = writeln!(
            out,
            "\t\tcase {event_type}:\n\t\t\ttry {{\n\t\t\t\treturn {{ kind: \"event\", eventType: {event_type}, event: decode{type_name}Value(object, \"Event\") }};\n\t\t\t}} catch (error) {{\n\t\t\t\treturn {{ kind: \"snapshot_resync\", reason: `event_payload_decode_failed:${{errorMessage(error)}}` }};\n\t\t\t}}"
        );
    }
    out.push_str(
        "\t\tdefault:\n\t\t\treturn { kind: \"snapshot_resync\", reason: `unknown_event_type:${eventTypeValue}` };\n\t}\n}\n\n",
    );
    Ok(())
}

fn ts_client_frame_dispatch(out: &mut String, model: &RuntimeModel) -> Result<(), Error> {
    let names = model
        .client_frames
        .iter()
        .map(|frame| frame.type_name.clone())
        .collect::<Vec<_>>()
        .join(" | ");
    let _ = writeln!(out, "export type ClientFrame = {names};\n");
    out.push_str("export type ClientFrameOutcome =\n");
    for frame in &model.client_frames {
        let wire = js_literal(&frame.wire_value);
        let _ = writeln!(out, "\t| {{ kind: {wire}; frame: {} }}", frame.type_name);
    }
    out.push_str("\t| { kind: \"failure\"; reason: string };\n\n");
    let kind_field = js_literal(&model.client_frames[0].kind_field);
    let _ = writeln!(
        out,
        "export function dispatchClientFrame(input: unknown): ClientFrameOutcome {{\n\tlet value: unknown;\n\ttry {{\n\t\tvalue = parseJsonInput(input);\n\t}} catch (error) {{\n\t\treturn {{ kind: \"failure\", reason: `invalid_frame_json:${{errorMessage(error)}}` }};\n\t}}\n\tlet object: Record<string, unknown>;\n\ttry {{\n\t\tobject = expectRecord(value, \"ClientFrame\");\n\t}} catch (error) {{\n\t\treturn {{ kind: \"failure\", reason: `invalid_frame:${{errorMessage(error)}}` }};\n\t}}\n\tconst kindValue = object[{kind_field}];\n\tif (typeof kindValue !== \"string\") {{\n\t\treturn {{ kind: \"failure\", reason: \"missing_or_invalid_client_frame_kind\" }};\n\t}}\n\tswitch (kindValue) {{"
    );
    for frame in &model.client_frames {
        let wire = js_literal(&frame.wire_value);
        let type_name = &frame.type_name;
        let _ = writeln!(
            out,
            "\t\tcase {wire}:\n\t\t\ttry {{\n\t\t\t\treturn {{ kind: {wire}, frame: decode{type_name}Value(object, \"ClientFrame\") }};\n\t\t\t}} catch (error) {{\n\t\t\t\treturn {{ kind: \"failure\", reason: `frame_decode_failed:${{errorMessage(error)}}` }};\n\t\t\t}}"
        );
    }
    out.push_str(
        "\t\tdefault:\n\t\t\treturn { kind: \"failure\", reason: `unknown_client_frame_kind:${kindValue}` };\n\t}\n}\n\n",
    );
    Ok(())
}

fn ts_server_frame_dispatch(
    out: &mut String,
    model: &RuntimeModel,
    error_support: bool,
    event_support: bool,
) -> Result<(), Error> {
    let names = model
        .server_frames
        .iter()
        .map(|frame| frame.type_name.clone())
        .collect::<Vec<_>>()
        .join(" | ");
    let _ = writeln!(out, "export type ServerFrame = {names};\n");
    let generic_error = model
        .server_frames
        .iter()
        .any(|frame| model.is_error_frame(frame))
        && error_support;
    out.push_str("export type ServerFrameOutcome =\n");
    for frame in &model.server_frames {
        let wire = js_literal(&frame.wire_value);
        let type_name = &frame.type_name;
        if model.is_event_frame(frame) && event_support {
            let _ = writeln!(
                out,
                "\t| {{ kind: {wire}; frame: {type_name}; event: EventDispatchOutcome }}"
            );
        } else {
            let _ = writeln!(out, "\t| {{ kind: {wire}; frame: {type_name} }}");
        }
    }
    if generic_error {
        out.push_str("\t| { kind: \"generic_error\"; error: GenericErrorBody }\n");
    }
    out.push_str("\t| { kind: \"snapshot_resync\"; reason: string };\n\n");
    let kind_field = js_literal(&model.server_frames[0].kind_field);
    let _ = writeln!(
        out,
        "export function dispatchServerFrame(input: unknown): ServerFrameOutcome {{\n\tlet value: unknown;\n\ttry {{\n\t\tvalue = parseJsonInput(input);\n\t}} catch (error) {{\n\t\treturn {{ kind: \"snapshot_resync\", reason: `invalid_frame_json:${{errorMessage(error)}}` }};\n\t}}\n\tlet object: Record<string, unknown>;\n\ttry {{\n\t\tobject = expectRecord(value, \"ServerFrame\");\n\t}} catch (error) {{\n\t\treturn {{ kind: \"snapshot_resync\", reason: `invalid_frame:${{errorMessage(error)}}` }};\n\t}}\n\tconst kindValue = object[{kind_field}];\n\tif (typeof kindValue !== \"string\") {{\n\t\treturn {{ kind: \"snapshot_resync\", reason: \"missing_or_invalid_server_frame_kind\" }};\n\t}}\n\tswitch (kindValue) {{"
    );
    for frame in &model.server_frames {
        let wire = js_literal(&frame.wire_value);
        let type_name = &frame.type_name;
        if model.is_event_frame(frame) && event_support {
            let event_field = js_literal(
                &model
                    .frame_field_with_type(frame, "Event")
                    .unwrap_or_else(|| "event".to_string()),
            );
            let _ = writeln!(
                out,
                "\t\tcase {wire}: {{\n\t\t\tconst eventValue = object[{event_field}];\n\t\t\tconst eventOutcome = dispatchEvent(eventValue);\n\t\t\tif (eventOutcome.kind === \"snapshot_resync\") {{\n\t\t\t\treturn eventOutcome;\n\t\t\t}}\n\t\t\ttry {{\n\t\t\t\tconst frame = decode{type_name}Value(object, \"ServerFrame\");\n\t\t\t\treturn {{ kind: {wire}, frame, event: eventOutcome }};\n\t\t\t}} catch (error) {{\n\t\t\t\treturn {{ kind: \"snapshot_resync\", reason: `frame_decode_failed:${{errorMessage(error)}}` }};\n\t\t\t}}\n\t\t}}"
            );
        } else if model.is_error_frame(frame) && error_support {
            let error_field = js_literal(
                &model
                    .frame_field_with_type(frame, "ErrorBody")
                    .unwrap_or_else(|| "error".to_string()),
            );
            let _ = writeln!(
                out,
                "\t\tcase {wire}: {{\n\t\t\tconst errorValue = object[{error_field}];\n\t\t\tconst errorOutcome = dispatchError(errorValue);\n\t\t\tif (errorOutcome.kind === \"snapshot_resync\") {{\n\t\t\t\treturn errorOutcome;\n\t\t\t}}\n\t\t\tif (errorOutcome.kind === \"generic_error\") {{\n\t\t\t\treturn {{ kind: \"generic_error\", error: errorOutcome.error }};\n\t\t\t}}\n\t\t\ttry {{\n\t\t\t\tconst frame = decode{type_name}Value(object, \"ServerFrame\");\n\t\t\t\treturn {{ kind: {wire}, frame }};\n\t\t\t}} catch (error) {{\n\t\t\t\treturn {{ kind: \"snapshot_resync\", reason: `frame_decode_failed:${{errorMessage(error)}}` }};\n\t\t\t}}\n\t\t}}"
            );
        } else {
            let _ = writeln!(
                out,
                "\t\tcase {wire}:\n\t\t\ttry {{\n\t\t\t\treturn {{ kind: {wire}, frame: decode{type_name}Value(object, \"ServerFrame\") }};\n\t\t\t}} catch (error) {{\n\t\t\t\treturn {{ kind: \"snapshot_resync\", reason: `frame_decode_failed:${{errorMessage(error)}}` }};\n\t\t\t}}"
            );
        }
    }
    out.push_str(
        "\t\tdefault:\n\t\t\treturn { kind: \"snapshot_resync\", reason: `unknown_server_frame_kind:${kindValue}` };\n\t}\n}\n\n",
    );
    Ok(())
}

fn ts_command_dispatch(
    out: &mut String,
    enumeration: &AlgebraicEnumModel,
    type_name: &str,
    outcome_field: &str,
    function_suffix: &str,
) -> Result<(), Error> {
    let tag_key = js_literal(&enumeration.tag_key);
    let outcome_type = format!("{type_name}DispatchOutcome");
    let function_name = if function_suffix == "command" {
        "dispatchCommand".to_string()
    } else {
        "dispatchCommandResult".to_string()
    };
    let _ = writeln!(
        out,
        "export type {outcome_type} =\n\t| {{ kind: \"{outcome_field}\"; {outcome_field}: {type_name} }}\n\t| {{ kind: \"failure\"; reason: string }};\n"
    );
    let _ = writeln!(
        out,
        "export function {function_name}(input: unknown): {outcome_type} {{\n\tlet value: unknown;\n\ttry {{\n\t\tvalue = parseJsonInput(input);\n\t}} catch (error) {{\n\t\treturn {{ kind: \"failure\", reason: `invalid_json:${{errorMessage(error)}}` }};\n\t}}\n\tlet object: Record<string, unknown>;\n\ttry {{\n\t\tobject = expectRecord(value, \"{type_name}\");\n\t}} catch (error) {{\n\t\treturn {{ kind: \"failure\", reason: `invalid_{function_suffix}:${{errorMessage(error)}}` }};\n\t}}\n\tconst tag = object[{tag_key}];\n\tif (typeof tag !== \"string\") {{\n\t\treturn {{ kind: \"failure\", reason: \"missing_or_invalid_{function_suffix}_type\" }};\n\t}}\n\tswitch (tag) {{"
    );
    for variant in &enumeration.variants {
        let wire_tag = js_literal(variant.wire_tag());
        let _ = writeln!(
            out,
            "\t\tcase {wire_tag}:\n\t\t\ttry {{\n\t\t\t\treturn {{ kind: \"{outcome_field}\", {outcome_field}: decode{type_name}Value(object, \"{type_name}\") }};\n\t\t\t}} catch (error) {{\n\t\t\t\treturn {{ kind: \"failure\", reason: `{function_suffix}_decode_failed:${{errorMessage(error)}}` }};\n\t\t\t}}"
        );
    }
    let _ = writeln!(
        out,
        "\t\tdefault:\n\t\t\treturn {{ kind: \"failure\", reason: `unknown_{function_suffix}_type:${{String(tag)}}` }};\n\t}}\n}}\n"
    );
    Ok(())
}

impl AlgebraicVariantModel {
    fn wire_tag(&self) -> &str {
        match self {
            Self::Unit { wire_tag, .. }
            | Self::Tuple { wire_tag, .. }
            | Self::AnonymousStruct { wire_tag, .. } => wire_tag,
        }
    }
}

// ---------------------------------------------------------------------------
// Swift
// ---------------------------------------------------------------------------

fn swift_type(ty: &RustType) -> Result<String, Error> {
    match ty {
        RustType::Special(special) => match special {
            SpecialRustType::String | SpecialRustType::DateTime | SpecialRustType::Char => {
                Ok("String".to_string())
            }
            SpecialRustType::Bool => Ok("Bool".to_string()),
            SpecialRustType::U53 | SpecialRustType::U64 => Ok("UInt64".to_string()),
            SpecialRustType::I54 | SpecialRustType::I64 => Ok("Int64".to_string()),
            SpecialRustType::I8
            | SpecialRustType::I16
            | SpecialRustType::I32
            | SpecialRustType::U8
            | SpecialRustType::U16
            | SpecialRustType::U32
            | SpecialRustType::ISize
            | SpecialRustType::USize => Ok("Int".to_string()),
            SpecialRustType::F32 | SpecialRustType::F64 => Ok("Double".to_string()),
            SpecialRustType::Option(inner) => Ok(format!("{}?", swift_type(inner)?)),
            SpecialRustType::Vec(inner)
            | SpecialRustType::Array(inner, _)
            | SpecialRustType::Slice(inner) => Ok(format!("[{}]", swift_type(inner)?)),
            SpecialRustType::HashMap(_, _) => Err(unsupported(
                "Swift",
                "non-string map fields are not part of the wire contract",
            )),
            SpecialRustType::Unit => Ok("Void".to_string()),
        },
        RustType::Simple { id } => Ok(id.clone()),
        RustType::Generic { id, .. } => Err(unsupported(
            "Swift",
            format!("generic contract type `{id}` is not supported"),
        )),
    }
}

fn swift_ident(name: &str) -> String {
    match name {
        "associatedtype" | "class" | "deinit" | "enum" | "extension" | "fileprivate" | "func"
        | "import" | "init" | "inout" | "internal" | "let" | "open" | "operator" | "private"
        | "protocol" | "public" | "rethrows" | "static" | "struct" | "subscript" | "typealias"
        | "var" | "break" | "case" | "continue" | "default" | "defer" | "do" | "else"
        | "fallthrough" | "for" | "guard" | "if" | "in" | "repeat" | "return" | "switch"
        | "where" | "while" | "as" | "Any" | "catch" | "false" | "is" | "nil" | "super"
        | "self" | "Self" | "throw" | "throws" | "true" | "try" => format!("`{name}`"),
        _ => name.to_string(),
    }
}

fn swift_helpers(out: &mut String) {
    out.push_str(
        r#"public struct ContractWireCodingKey: CodingKey, Sendable {
	public var stringValue: String
	public var intValue: Int?

	public init(_ name: String) {
		self.stringValue = name
		self.intValue = nil
	}

	public init?(stringValue: String) {
		self.stringValue = stringValue
		self.intValue = nil
	}

	public init?(intValue: Int) {
		self.stringValue = String(intValue)
		self.intValue = intValue
	}
}

public enum ContractWire {
	public static func makeDecoder() -> JSONDecoder {
		JSONDecoder()
	}

	public static func makeEncoder() -> JSONEncoder {
		let encoder = JSONEncoder()
		encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
		return encoder
	}

	public static func decode<T: Decodable>(_ type: T.Type, from data: Data) throws -> T {
		try makeDecoder().decode(type, from: data)
	}

	public static func decode<T: Decodable>(_ type: T.Type, from json: String) throws -> T {
		try decode(type, from: Data(json.utf8))
	}

	public static func encode<T: Encodable>(_ value: T) throws -> Data {
		try makeEncoder().encode(value)
	}

	public static func encodeJSON<T: Encodable>(_ value: T) throws -> String {
		let data = try encode(value)
		return String(decoding: data, as: UTF8.self) + "\n"
	}

	public static func jsonObject(from data: Data) -> [String: Any]? {
		guard let root = try? JSONSerialization.jsonObject(with: data) else {
			return nil
		}
		return root as? [String: Any]
	}

	public static func data(from object: [String: Any]) -> Data? {
		try? JSONSerialization.data(withJSONObject: object)
	}
}

"#,
    );
}

fn swift_type_functions(out: &mut String, name: &str) {
    let _ = writeln!(
        out,
        "public func decode{name}(_ data: Data) throws -> {name} {{\n\ttry ContractWire.decode({name}.self, from: data)\n}}\n"
    );
    let _ = writeln!(
        out,
        "public func decode{name}(_ json: String) throws -> {name} {{\n\ttry ContractWire.decode({name}.self, from: json)\n}}\n"
    );
    let _ = writeln!(
        out,
        "public func encode{name}(_ value: {name}) throws -> Data {{\n\ttry ContractWire.encode(value)\n}}\n"
    );
    let _ = writeln!(
        out,
        "public func encode{name}JSON(_ value: {name}) throws -> String {{\n\ttry ContractWire.encodeJSON(value)\n}}\n"
    );
}

fn swift_encode_method(structure: &StructModel) -> String {
    let mut method = String::new();
    method.push_str("\n\tpublic func encode(to encoder: Encoder) throws {\n");
    method.push_str("\t\tvar container = encoder.container(keyedBy: ContractWireCodingKey.self)\n");
    for field in &structure.fields {
        let property = swift_ident(&field.wire_name);
        let key = swift_string_literal(&field.wire_name);
        if field.optional {
            if field.skip_when_none {
                let _ = writeln!(
                    method,
                    "\t\ttry container.encodeIfPresent(self.{property}, forKey: ContractWireCodingKey({key}))"
                );
            } else {
                let _ = writeln!(
                    method,
                    "\t\tif let value = self.{property} {{\n\t\t\ttry container.encode(value, forKey: ContractWireCodingKey({key}))\n\t\t}} else {{\n\t\t\ttry container.encodeNil(forKey: ContractWireCodingKey({key}))\n\t\t}}"
                );
            }
        } else {
            let _ = writeln!(
                method,
                "\t\ttry container.encode(self.{property}, forKey: ContractWireCodingKey({key}))"
            );
        }
    }
    method.push_str("\t}\n");
    method
}

pub(crate) fn inject_swift_encoders(swift_output: String, model: &RuntimeModel) -> String {
    let mut output = escape_swift_keyword_enum_cases(swift_output, model);
    for structure in model.structs.values() {
        let needs_explicit_nil = structure
            .fields
            .iter()
            .any(|field| field.optional && !field.skip_when_none);
        if !needs_explicit_nil {
            continue;
        }
        let marker = format!("public struct {}: Codable {{", structure.name);
        let Some(start) = output.find(&marker) else {
            continue;
        };
        let body_start = start + marker.len();
        let mut line_start = body_start;
        let mut insert_at = None;
        for line in output[body_start..].split_inclusive('\n') {
            if line.trim_end() == "}" {
                insert_at = Some(line_start);
                break;
            }
            line_start += line.len();
        }
        if let Some(position) = insert_at {
            let method = swift_encode_method(structure);
            output.insert_str(position, &format!("{method}\n"));
        }
    }
    output
}

/// typeshare-core 1.13.4 escapes Swift-keyword algebraic enum case names in
/// declarations and coding keys, but not in the generated Codable switch,
/// assignment, or encoder references. Escape member usages such as
/// `.init`/`CodingKeys.init` inside each generated algebraic enum body.
fn escape_swift_keyword_enum_cases(mut output: String, model: &RuntimeModel) -> String {
    for name in model.algebraic_enums.keys() {
        let marker = format!("public enum {name}: Codable {{");
        let Some(start) = output.find(&marker) else {
            continue;
        };
        let block_start = start + marker.len();
        let Some(relative_end) = output[block_start..].find("\n}\n") else {
            continue;
        };
        let block_end = block_start + relative_end + "\n}\n".len();
        let mut block = output[block_start..block_end].to_string();
        let mut keyword_cases = Vec::new();
        for line in block.lines() {
            let Some(rest) = line.strip_prefix("\tcase ") else {
                continue;
            };
            let Some(rest) = rest.strip_prefix('`') else {
                continue;
            };
            if let Some(end) = rest.find('`') {
                keyword_cases.push(rest[..end].to_string());
            }
        }
        for keyword_case in keyword_cases {
            block = escape_swift_member_usages(&block, &keyword_case);
        }
        output.replace_range(block_start..block_end, &block);
    }
    output
}

fn escape_swift_member_usages(block: &str, member: &str) -> String {
    let needle = format!(".{member}");
    let mut escaped = String::with_capacity(block.len());
    let mut last = 0;
    let mut search = 0;
    while let Some(relative) = block[search..].find(&needle) {
        let start = search + relative;
        let after = start + needle.len();
        let boundary = block
            .as_bytes()
            .get(after)
            .is_none_or(|byte| !(byte.is_ascii_alphanumeric() || *byte == b'_'));
        if boundary {
            escaped.push_str(&block[last..start]);
            escaped.push('.');
            escaped.push('`');
            escaped.push_str(member);
            escaped.push('`');
            last = after;
        }
        search = after;
    }
    escaped.push_str(&block[last..]);
    escaped
}

pub(crate) fn generate_swift_runtime(model: &RuntimeModel) -> Result<String, Error> {
    let mut out = String::new();
    out.push_str("\n// MARK: - Generated runtime decoders, encoders, and tag dispatch\n\n");
    swift_helpers(&mut out);

    for name in model.unit_enums.keys() {
        swift_type_functions(&mut out, name);
    }
    for name in model.structs.keys() {
        swift_type_functions(&mut out, name);
    }
    for name in model.algebraic_enums.keys() {
        swift_type_functions(&mut out, name);
    }

    swift_dispatch(&mut out, model)?;
    Ok(out)
}

fn swift_dispatch(out: &mut String, model: &RuntimeModel) -> Result<(), Error> {
    let error_fields = model.error_field_names();
    let error_support = model.unit_enums.contains_key("ErrorCode") && error_fields.is_some();

    if let (true, Some(fields)) = (error_support, error_fields.as_ref()) {
        swift_generic_error_struct(out, model, fields)?;
        swift_error_dispatch(out, fields)?;
    }

    let event_support = model.structs.contains_key("Event") || !model.events.is_empty();
    if event_support {
        swift_event_dispatch(out, model)?;
    }

    if !model.client_frames.is_empty() {
        swift_client_frame_dispatch(out, model)?;
    }
    if !model.server_frames.is_empty() {
        swift_server_frame_dispatch(out, model, error_support, event_support)?;
    }
    if let Some(command) = model.algebraic_enums.get("Command") {
        swift_command_dispatch(out, command, "Command", "command", "command")?;
    }
    if let Some(command_result) = model.algebraic_enums.get("CommandResult") {
        swift_command_dispatch(
            out,
            command_result,
            "CommandResult",
            "result",
            "commandResult",
        )?;
    }
    Ok(())
}

fn swift_generic_error_struct(
    out: &mut String,
    model: &RuntimeModel,
    fields: &ErrorFieldNames,
) -> Result<(), Error> {
    let body = model
        .structs
        .get("ErrorBody")
        .ok_or_else(|| unsupported("Swift", "ErrorBody missing"))?;
    out.push_str("public struct GenericErrorBody: Codable {\n");
    let mut declarations = Vec::new();
    let mut parameters = Vec::new();
    let mut assignments = Vec::new();
    for field in &body.fields {
        let property = swift_ident(&field.wire_name);
        let ty = if field.wire_name == fields.code {
            "String".to_string()
        } else if let Some(inner) = RuntimeModel::option_inner(&field.ty) {
            format!("{}?", swift_type(inner)?)
        } else {
            swift_type(&field.ty)?
        };
        declarations.push(format!("\tpublic let {property}: {ty}"));
        parameters.push(format!("{property}: {ty}"));
        assignments.push(format!("\t\tself.{property} = {property}"));
    }
    for declaration in declarations {
        let _ = writeln!(out, "{declaration}");
    }
    let _ = writeln!(
        out,
        "\n\tpublic init({}) {{\n{}\n\t}}\n}}\n",
        parameters.join(", "),
        assignments.join("\n")
    );
    Ok(())
}

fn swift_error_dispatch(out: &mut String, fields: &ErrorFieldNames) -> Result<(), Error> {
    let code = swift_string_literal(&fields.code);
    out.push_str(
        "public enum ContractErrorOutcome {\n\tcase typed(ErrorBody)\n\tcase generic(GenericErrorBody)\n\tcase snapshotResync(reason: String)\n}\n\n",
    );
    out.push_str(
        "public func dispatchError(_ data: Data) -> ContractErrorOutcome {\n\tguard let object = ContractWire.jsonObject(from: data) else {\n\t\treturn .snapshotResync(reason: \"invalid_error_json\")\n\t}\n\treturn dispatchErrorObject(object)\n}\n\n",
    );
    out.push_str(
        "public func dispatchError(json: String) -> ContractErrorOutcome {\n\tdispatchError(Data(json.utf8))\n}\n\n",
    );
    let _ = writeln!(
        out,
        "public func dispatchErrorObject(_ object: [String: Any]) -> ContractErrorOutcome {{\n\tguard let code = object[{code}] as? String else {{\n\t\treturn .snapshotResync(reason: \"missing_or_invalid_error_code\")\n\t}}\n\tif ErrorCode(rawValue: code) != nil {{\n\t\tguard let errorData = ContractWire.data(from: object),\n\t\t\tlet body = try? ContractWire.decode(ErrorBody.self, from: errorData)\n\t\telse {{\n\t\t\treturn .snapshotResync(reason: \"error_payload_decode_failed\")\n\t\t}}\n\t\treturn .typed(body)\n\t}}\n\tguard let errorData = ContractWire.data(from: object),\n\t\tlet body = try? ContractWire.decode(GenericErrorBody.self, from: errorData)\n\telse {{\n\t\treturn .snapshotResync(reason: \"generic_error_decode_failed\")\n\t}}\n\treturn .generic(body)\n}}\n\n"
    );
    Ok(())
}

fn swift_event_dispatch(out: &mut String, model: &RuntimeModel) -> Result<(), Error> {
    let type_field = swift_string_literal(&model.event_type_field());
    out.push_str("public enum ContractEventOutcome {\n");
    for event in &model.events {
        let _ = writeln!(out, "\tcase {}({})", event.case_name, event.type_name);
    }
    out.push_str("\tcase snapshotResync(reason: String)\n\n\tpublic var eventType: String? {\n\t\tswitch self {\n");
    for event in &model.events {
        let _ = writeln!(
            out,
            "\t\tcase .{}:\n\t\t\treturn {}",
            event.case_name,
            swift_string_literal(&event.event_type)
        );
    }
    out.push_str("\t\tcase .snapshotResync:\n\t\t\treturn nil\n\t\t}\n\t}\n}\n\n");
    out.push_str(
        "public func dispatchEvent(_ data: Data) -> ContractEventOutcome {\n\tguard let object = ContractWire.jsonObject(from: data) else {\n\t\treturn .snapshotResync(reason: \"invalid_event_json\")\n\t}\n\treturn dispatchEventObject(object)\n}\n\n",
    );
    out.push_str(
        "public func dispatchEvent(json: String) -> ContractEventOutcome {\n\tdispatchEvent(Data(json.utf8))\n}\n\n",
    );
    let _ = writeln!(
        out,
        "public func dispatchEventObject(_ object: [String: Any]) -> ContractEventOutcome {{\n\tguard let eventType = object[{type_field}] as? String else {{\n\t\treturn .snapshotResync(reason: \"missing_or_invalid_event_type\")\n\t}}\n\tswitch eventType {{"
    );
    for event in &model.events {
        let event_type = swift_string_literal(&event.event_type);
        let _ = writeln!(
            out,
            "\tcase {event_type}:\n\t\tguard let eventData = ContractWire.data(from: object),\n\t\t\tlet event = try? ContractWire.decode({}.self, from: eventData)\n\t\telse {{\n\t\t\treturn .snapshotResync(reason: \"event_payload_decode_failed:\\(eventType)\")\n\t\t}}\n\t\treturn .{}(event)",
            event.type_name, event.case_name
        );
    }
    out.push_str(
        "\tdefault:\n\t\treturn .snapshotResync(reason: \"unknown_event_type:\\(eventType)\")\n\t}\n}\n\n",
    );
    Ok(())
}

fn swift_client_frame_dispatch(out: &mut String, model: &RuntimeModel) -> Result<(), Error> {
    out.push_str("public enum ContractClientFrameOutcome {\n");
    for frame in &model.client_frames {
        let case_name = lower_camel(
            frame
                .type_name
                .strip_suffix("Frame")
                .unwrap_or(&frame.type_name),
        );
        let _ = writeln!(out, "\tcase {case_name}({})", frame.type_name);
    }
    out.push_str("\tcase failure(reason: String)\n}\n\n");
    out.push_str(
        "public func dispatchClientFrame(_ data: Data) -> ContractClientFrameOutcome {\n\tguard let object = ContractWire.jsonObject(from: data) else {\n\t\treturn .failure(reason: \"invalid_frame_json\")\n\t}\n",
    );
    let kind_field = swift_string_literal(&model.client_frames[0].kind_field);
    let _ = writeln!(
        out,
        "\tguard let kind = object[{kind_field}] as? String else {{\n\t\treturn .failure(reason: \"missing_or_invalid_client_frame_kind\")\n\t}}\n\tswitch kind {{"
    );
    for frame in &model.client_frames {
        let wire = swift_string_literal(&frame.wire_value);
        let case_name = lower_camel(
            frame
                .type_name
                .strip_suffix("Frame")
                .unwrap_or(&frame.type_name),
        );
        let _ = writeln!(
            out,
            "\tcase {wire}:\n\t\tguard let frame = try? ContractWire.decode({}.self, from: data) else {{\n\t\t\treturn .failure(reason: \"frame_decode_failed:\\(kind)\")\n\t\t}}\n\t\treturn .{case_name}(frame)",
            frame.type_name
        );
    }
    out.push_str(
        "\tdefault:\n\t\treturn .failure(reason: \"unknown_client_frame_kind:\\(kind)\")\n\t}\n}\n\n",
    );
    out.push_str(
        "public func dispatchClientFrame(json: String) -> ContractClientFrameOutcome {\n\tdispatchClientFrame(Data(json.utf8))\n}\n\n",
    );
    Ok(())
}

fn swift_server_frame_dispatch(
    out: &mut String,
    model: &RuntimeModel,
    error_support: bool,
    event_support: bool,
) -> Result<(), Error> {
    let has_generic_error = model
        .server_frames
        .iter()
        .any(|frame| model.is_error_frame(frame))
        && error_support;
    out.push_str("public enum ContractServerFrameOutcome {\n");
    for frame in &model.server_frames {
        let case_name = lower_camel(
            frame
                .type_name
                .strip_suffix("Frame")
                .unwrap_or(&frame.type_name),
        );
        if model.is_event_frame(frame) && event_support {
            let _ = writeln!(
                out,
                "\tcase {case_name}({}, ContractEventOutcome)",
                frame.type_name
            );
        } else {
            let _ = writeln!(out, "\tcase {case_name}({})", frame.type_name);
        }
    }
    if has_generic_error {
        out.push_str("\tcase genericError(GenericErrorBody)\n");
    }
    out.push_str("\tcase snapshotResync(reason: String)\n}\n\n");
    out.push_str(
        "public func dispatchServerFrame(_ data: Data) -> ContractServerFrameOutcome {\n\tguard let object = ContractWire.jsonObject(from: data) else {\n\t\treturn .snapshotResync(reason: \"invalid_frame_json\")\n\t}\n",
    );
    let kind_field = swift_string_literal(&model.server_frames[0].kind_field);
    let _ = writeln!(
        out,
        "\tguard let kind = object[{kind_field}] as? String else {{\n\t\treturn .snapshotResync(reason: \"missing_or_invalid_server_frame_kind\")\n\t}}\n\tswitch kind {{"
    );
    for frame in &model.server_frames {
        let wire = swift_string_literal(&frame.wire_value);
        let case_name = lower_camel(
            frame
                .type_name
                .strip_suffix("Frame")
                .unwrap_or(&frame.type_name),
        );
        if model.is_event_frame(frame) && event_support {
            let event_field = swift_string_literal(
                &model
                    .frame_field_with_type(frame, "Event")
                    .unwrap_or_else(|| "event".to_string()),
            );
            let _ = writeln!(
                out,
                "\tcase {wire}:\n\t\tguard let eventObject = object[{event_field}] as? [String: Any] else {{\n\t\t\treturn .snapshotResync(reason: \"missing_or_invalid_event\")\n\t\t}}\n\t\tlet eventOutcome = dispatchEventObject(eventObject)\n\t\tif case .snapshotResync(let reason) = eventOutcome {{\n\t\t\treturn .snapshotResync(reason: reason)\n\t\t}}\n\t\tguard let frame = try? ContractWire.decode({}.self, from: data) else {{\n\t\t\treturn .snapshotResync(reason: \"frame_decode_failed:\\(kind)\")\n\t\t}}\n\t\treturn .{case_name}(frame, eventOutcome)",
                frame.type_name
            );
        } else if model.is_error_frame(frame) && error_support {
            let error_field = swift_string_literal(
                &model
                    .frame_field_with_type(frame, "ErrorBody")
                    .unwrap_or_else(|| "error".to_string()),
            );
            let _ = writeln!(
                out,
                "\tcase {wire}:\n\t\tguard let errorObject = object[{error_field}] as? [String: Any] else {{\n\t\t\treturn .snapshotResync(reason: \"missing_or_invalid_error\")\n\t\t}}\n\t\tlet errorOutcome = dispatchErrorObject(errorObject)\n\t\tswitch errorOutcome {{\n\t\tcase .snapshotResync(let reason):\n\t\t\treturn .snapshotResync(reason: reason)\n\t\tcase .generic(let body):\n\t\t\treturn .genericError(body)\n\t\tcase .typed:\n\t\t\tguard let frame = try? ContractWire.decode({}.self, from: data) else {{\n\t\t\t\treturn .snapshotResync(reason: \"frame_decode_failed:\\(kind)\")\n\t\t\t}}\n\t\t\treturn .{case_name}(frame)\n\t\t}}",
                frame.type_name
            );
        } else {
            let _ = writeln!(
                out,
                "\tcase {wire}:\n\t\tguard let frame = try? ContractWire.decode({}.self, from: data) else {{\n\t\t\treturn .snapshotResync(reason: \"frame_decode_failed:\\(kind)\")\n\t\t}}\n\t\treturn .{case_name}(frame)",
                frame.type_name
            );
        }
    }
    out.push_str(
        "\tdefault:\n\t\treturn .snapshotResync(reason: \"unknown_server_frame_kind:\\(kind)\")\n\t}\n}\n\n",
    );
    out.push_str(
        "public func dispatchServerFrame(json: String) -> ContractServerFrameOutcome {\n\tdispatchServerFrame(Data(json.utf8))\n}\n\n",
    );
    Ok(())
}

fn swift_command_dispatch(
    out: &mut String,
    enumeration: &AlgebraicEnumModel,
    type_name: &str,
    outcome_field: &str,
    function_suffix: &str,
) -> Result<(), Error> {
    let tag_key = swift_string_literal(&enumeration.tag_key);
    let outcome_type = format!("Contract{type_name}Outcome");
    let function_name = if function_suffix == "command" {
        "dispatchCommand".to_string()
    } else {
        "dispatchCommandResult".to_string()
    };
    let _ = writeln!(
        out,
        "public enum {outcome_type} {{\n\tcase {outcome_field}({type_name})\n\tcase failure(reason: String)\n}}\n"
    );
    let _ = writeln!(
        out,
        "public func {function_name}(_ data: Data) -> {outcome_type} {{\n\tguard let object = ContractWire.jsonObject(from: data) else {{\n\t\treturn .failure(reason: \"invalid_json\")\n\t}}\n\tguard let tag = object[{tag_key}] as? String else {{\n\t\treturn .failure(reason: \"missing_or_invalid_{function_suffix}_type\")\n\t}}\n\tswitch tag {{"
    );
    for variant in &enumeration.variants {
        let wire_tag = swift_string_literal(variant.wire_tag());
        let _ = writeln!(
            out,
            "\tcase {wire_tag}:\n\t\tguard let decoded = try? ContractWire.decode({type_name}.self, from: data) else {{\n\t\t\treturn .failure(reason: \"{function_suffix}_decode_failed:\\(tag)\")\n\t\t}}\n\t\treturn .{outcome_field}(decoded)"
        );
    }
    let _ = writeln!(
        out,
        "\tdefault:\n\t\treturn .failure(reason: \"unknown_{function_suffix}_type:\\(tag)\")\n\t}}\n}}\n"
    );
    let json_function = if function_suffix == "command" {
        "dispatchCommand"
    } else {
        "dispatchCommandResult"
    };
    let _ = writeln!(
        out,
        "public func {json_function}(json: String) -> {outcome_type} {{\n\t{json_function}(Data(json.utf8))\n}}\n"
    );
    Ok(())
}
