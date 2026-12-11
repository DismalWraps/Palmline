// The Intel builds of the replacements, for an Intel card (`palmline_gpu`
// `shader_replace.rs`, `PALMLINE_INTEL_REPLACEMENTS`). Shared by `build.rs`,
// which compiles them into `target/shader-replace/intel-xe2/` (and its
// `heap-2097152/`), and the test `tests/intel_xe2.rs`. The sources in
// `shaders/replace/` are not changed: the builds every other card takes stay
// byte for byte what they were.
//
// What an Intel build changes:
//
// - Hit-only `Committed*()` getters of a ray query ([`HIT_ONLY_GETTERS`]) are
//   read only behind `CommittedStatus() != COMMITTED_NOTHING`, in a `[branch]`
//   block: DXR leaves them undefined after a miss, and on Intel's Xe2 compiler
//   (`igc-default64.dll`) a getter read after a miss follows the hit's
//   pointers and hangs the card (`DXGI_ERROR_DEVICE_HUNG`). A getter already
//   inside an `if (<q>.CommittedStatus() ...)` of its own query keeps its
//   place, the `if` taking `[branch]`; a run of declarations reading one query
//   becomes one guarded block, any other read a call of a guarded helper
//   ([`GUARDS_HEADER`]). Where it missed, the values are 0.
// - A `[WaveSize(32)]` compute program with no memory barrier at all that
//   reads back group memory it writes (`groupshared` arrays: the lanes of its
//   one console wave hand values on through them) gets `GroupMemoryBarrier()`
//   (a group memory fence, no group sync) before each statement that touches
//   such an array and after each that writes one ([`fence_group_memory`]). On
//   Xe2 a wave of 32 runs as two halves of 16, and without a fence one half
//   may read a slot before the other half's write is seen.
//
// From YXC0915/larp-arc 1200e97 (`apps/larp/build.rs`, GPL-3.0).

/// The helpers' header, written beside an Intel build's source.
#[allow(dead_code)]
pub const GUARDS_HEADER_NAME: &str = "intel_rayquery_guards.hlsli";

/// The hit-only getters of a guarded read: each returns 0 (of its type) unless the query
/// committed something.
#[allow(dead_code)]
pub const GUARDS_HEADER: &str = r#"#ifndef PALMLINE_INTEL_RAYQUERY_GUARDS
#define PALMLINE_INTEL_RAYQUERY_GUARDS

// Hit-only Committed*() getters are undefined while CommittedStatus() is
// COMMITTED_NOTHING (DXR 1.1); Intel's Xe2 compiler follows the hit's pointers
// in them and hangs the card after a miss. Each is read behind a real branch.
template<uint F> uint palmline_rq_CommittedInstanceIndex(inout RayQuery<F> q) { [branch] if (q.CommittedStatus() != COMMITTED_NOTHING) return q.CommittedInstanceIndex(); return 0u; }
template<uint F> uint palmline_rq_CommittedInstanceID(inout RayQuery<F> q) { [branch] if (q.CommittedStatus() != COMMITTED_NOTHING) return q.CommittedInstanceID(); return 0u; }
template<uint F> uint palmline_rq_CommittedInstanceContributionToHitGroupIndex(inout RayQuery<F> q) { [branch] if (q.CommittedStatus() != COMMITTED_NOTHING) return q.CommittedInstanceContributionToHitGroupIndex(); return 0u; }
template<uint F> uint palmline_rq_CommittedGeometryIndex(inout RayQuery<F> q) { [branch] if (q.CommittedStatus() != COMMITTED_NOTHING) return q.CommittedGeometryIndex(); return 0u; }
template<uint F> uint palmline_rq_CommittedPrimitiveIndex(inout RayQuery<F> q) { [branch] if (q.CommittedStatus() != COMMITTED_NOTHING) return q.CommittedPrimitiveIndex(); return 0u; }
template<uint F> bool palmline_rq_CommittedTriangleFrontFace(inout RayQuery<F> q) { [branch] if (q.CommittedStatus() != COMMITTED_NOTHING) return q.CommittedTriangleFrontFace(); return false; }
template<uint F> float2 palmline_rq_CommittedTriangleBarycentrics(inout RayQuery<F> q) { [branch] if (q.CommittedStatus() != COMMITTED_NOTHING) return q.CommittedTriangleBarycentrics(); return float2(0.0f, 0.0f); }
template<uint F> float3x4 palmline_rq_CommittedObjectToWorld3x4(inout RayQuery<F> q) { [branch] if (q.CommittedStatus() != COMMITTED_NOTHING) return q.CommittedObjectToWorld3x4(); return (float3x4)0; }
template<uint F> float3x4 palmline_rq_CommittedWorldToObject3x4(inout RayQuery<F> q) { [branch] if (q.CommittedStatus() != COMMITTED_NOTHING) return q.CommittedWorldToObject3x4(); return (float3x4)0; }
template<uint F> float4x3 palmline_rq_CommittedObjectToWorld4x3(inout RayQuery<F> q) { [branch] if (q.CommittedStatus() != COMMITTED_NOTHING) return q.CommittedObjectToWorld4x3(); return (float4x3)0; }
template<uint F> float4x3 palmline_rq_CommittedWorldToObject4x3(inout RayQuery<F> q) { [branch] if (q.CommittedStatus() != COMMITTED_NOTHING) return q.CommittedWorldToObject4x3(); return (float4x3)0; }
template<uint F> float3 palmline_rq_CommittedObjectRayOrigin(inout RayQuery<F> q) { [branch] if (q.CommittedStatus() != COMMITTED_NOTHING) return q.CommittedObjectRayOrigin(); return float3(0.0f, 0.0f, 0.0f); }
template<uint F> float3 palmline_rq_CommittedObjectRayDirection(inout RayQuery<F> q) { [branch] if (q.CommittedStatus() != COMMITTED_NOTHING) return q.CommittedObjectRayDirection(); return float3(0.0f, 0.0f, 0.0f); }

#endif
"#;

/// The getters [`guard_committed`] guards, longest names first.
pub const HIT_ONLY_GETTERS: [&str; 13] = [
    "CommittedInstanceContributionToHitGroupIndex",
    "CommittedTriangleBarycentrics",
    "CommittedTriangleFrontFace",
    "CommittedObjectRayDirection",
    "CommittedObjectToWorld3x4",
    "CommittedWorldToObject3x4",
    "CommittedObjectToWorld4x3",
    "CommittedWorldToObject4x3",
    "CommittedObjectRayOrigin",
    "CommittedPrimitiveIndex",
    "CommittedGeometryIndex",
    "CommittedInstanceIndex",
    "CommittedInstanceID",
];

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_ident(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(is_ident_byte) && !s.as_bytes()[0].is_ascii_digit()
}

/// The query an `if (<q>.CommittedStatus() == COMMITTED_TRIANGLE_HIT)` (or `!=
/// COMMITTED_NOTHING`, `== 1u`, `!= 0u`; with or without `[branch]` and an opening brace)
/// guards, for a line of code that is one.
fn guard_if(code: &str) -> Option<&str> {
    let mut s = code.trim();
    if let Some(rest) = s.strip_prefix("[branch]") {
        s = rest.trim_start();
    }
    s = s.strip_suffix('{').unwrap_or(s).trim_end();
    let inner = s.strip_prefix("if")?.trim_start().strip_prefix('(')?.strip_suffix(')')?.trim();
    let dot = inner.find(".CommittedStatus()")?;
    let rq = inner[..dot].trim();
    if !is_ident(rq) {
        return None;
    }
    let cond: String = inner[dot + ".CommittedStatus()".len()..].chars().filter(|c| !c.is_ascii_whitespace()).collect();
    matches!(cond.as_str(), "==COMMITTED_TRIANGLE_HIT" | "==1u" | "!=COMMITTED_NOTHING" | "!=0u").then_some(rq)
}

/// A declaration `<type> <name> = <q>.<getter>();` on a line of its own.
struct Declaration {
    indent: String,
    ty: String,
    name: String,
    rq: String,
    getter: &'static str,
    comment: String,
}

/// What a variable of HLSL type `ty` starts as where the query missed.
fn zero_of(ty: &str) -> Option<&'static str> {
    Some(match ty {
        "bool" => "false",
        "uint" => "0u",
        "int" => "0",
        "float" => "0.0f",
        "float2" => "float2(0.0f, 0.0f)",
        "float3" => "float3(0.0f, 0.0f, 0.0f)",
        "float4" => "float4(0.0f, 0.0f, 0.0f, 0.0f)",
        "float3x4" => "(float3x4)0",
        "float4x3" => "(float4x3)0",
        _ => return None,
    })
}

fn declaration(code: &str, comment: &str) -> Option<Declaration> {
    let indent = &code[..code.len() - code.trim_start().len()];
    let statement = code.trim().strip_suffix(';')?.trim_end();
    let (lhs, rhs) = statement.split_once('=')?;
    let mut words = lhs.split_whitespace();
    let (ty, name) = (words.next()?, words.next()?);
    if words.next().is_some() || zero_of(ty).is_none() || !is_ident(name) {
        return None;
    }
    let (rq, call) = rhs.trim().split_once('.')?;
    if !is_ident(rq) {
        return None;
    }
    let getter = HIT_ONLY_GETTERS.iter().copied().find(|g| call.trim().strip_prefix(g).is_some_and(|r| r.trim() == "()"))?;
    Some(Declaration {
        indent: indent.to_owned(),
        ty: ty.to_owned(),
        name: name.to_owned(),
        rq: rq.to_owned(),
        getter,
        comment: comment.to_owned(),
    })
}

/// The declarations of `batch` (one query, one indent) into `out`: one alone as a helper's
/// call, more as their zeros and one guarded block that sets them.
fn flush(out: &mut String, batch: &mut Vec<Declaration>, nl: &str) {
    match batch.len() {
        0 => {}
        1 => {
            let d = batch.pop().expect("one");
            out.push_str(&format!("{}{} {} = palmline_rq_{}({});{}{nl}", d.indent, d.ty, d.name, d.getter, d.rq, d.comment));
        }
        _ => {
            let (indent, rq) = (batch[0].indent.clone(), batch[0].rq.clone());
            for d in batch.iter() {
                out.push_str(&format!("{}{} {} = {};{nl}", d.indent, d.ty, d.name, zero_of(&d.ty).expect("checked")));
            }
            out.push_str(&format!("{indent}[branch] if ({rq}.CommittedStatus() != COMMITTED_NOTHING){nl}{indent}{{{nl}"));
            for d in batch.drain(..) {
                out.push_str(&format!("{indent}    {} = {}.{}();{}{nl}", d.name, d.rq, d.getter, d.comment));
            }
            out.push_str(&format!("{indent}}}{nl}"));
        }
    }
}

/// Each hit-only getter call in `code` that no enclosing guard of its query covers:
/// (start of the query's name, end of the call, query, getter).
fn unguarded<'a>(code: &'a str, guarded: &[(usize, String)]) -> Vec<(usize, usize, &'a str, &'static str)> {
    let bytes = code.as_bytes();
    let mut found = Vec::new();
    let mut cursor = 0;
    while let Some(rel) = code[cursor..].find(".Committed") {
        let dot = cursor + rel;
        let after = &code[dot + 1..];
        let Some(getter) = HIT_ONLY_GETTERS
            .iter()
            .copied()
            .find(|g| after.strip_prefix(g).is_some_and(|r| r.trim_start().starts_with("()")))
        else {
            cursor = dot + 1;
            continue;
        };
        let mut start = dot;
        while start > 0 && is_ident_byte(bytes[start - 1]) {
            start -= 1;
        }
        let rest = &after[getter.len()..];
        let end = dot + 1 + getter.len() + rest.find("()").expect("checked") + 2;
        let rq = &code[start..dot];
        if is_ident(rq) && !guarded.iter().any(|(_, g)| g == rq) {
            found.push((start, end, rq, getter));
        }
        cursor = end;
    }
    found
}

/// `src` with every hit-only getter read guarded (module comment), and the helpers'
/// header included first. `None` when nothing in it reads one.
pub fn guard_committed(src: &str) -> Option<String> {
    let nl = if src.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out = String::with_capacity(src.len() + 1024);
    out.push_str(&format!("#include \"{GUARDS_HEADER_NAME}\"{nl}"));
    let mut changed = false;
    let mut depth = 0usize;
    // (brace depth, query) of each open guarded block
    let mut guarded: Vec<(usize, String)> = Vec::new();
    // a guard whose block opens on a later line
    let mut pending: Option<String> = None;
    let mut batch: Vec<Declaration> = Vec::new();
    let lines: Vec<&str> = src.split('\n').collect();
    for (n, raw) in lines.iter().enumerate() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let last = n + 1 == lines.len();
        let (code, comment) = match line.find("//") {
            Some(at) => (&line[..at], &line[at..]),
            None => (line, ""),
        };
        let guard = guard_if(code).map(str::to_owned);
        let braces = code.contains('{') || code.contains('}');
        if !braces
            && guard.is_none()
            && !unguarded(code, &guarded).is_empty()
            && let Some(d) = declaration(code, comment)
        {
            if batch.last().is_some_and(|p| p.rq != d.rq || p.indent != d.indent) {
                flush(&mut out, &mut batch, nl);
            }
            batch.push(d);
            changed = true;
            continue;
        }
        flush(&mut out, &mut batch, nl);
        if let Some(rq) = &guard
            && !code.contains('{')
        {
            pending = Some(rq.clone());
        }
        let mut here = guard.clone();
        for ch in code.chars() {
            if ch == '{' {
                depth += 1;
                if let Some(rq) = here.take().or_else(|| pending.take()) {
                    guarded.push((depth, rq));
                }
            } else if ch == '}' {
                while guarded.last().is_some_and(|(d, _)| *d == depth) {
                    guarded.pop();
                }
                depth = depth.saturating_sub(1);
            }
        }
        if !code.contains('{') && guard.is_none() && !code.trim().is_empty() {
            pending = None;
        }
        if guard.is_some() && !code.trim_start().starts_with("[branch]") {
            let indent = code.len() - code.trim_start().len();
            out.push_str(&code[..indent]);
            out.push_str("[branch] ");
            out.push_str(&code[indent..]);
            changed = true;
        } else {
            let calls = unguarded(code, &guarded);
            let mut at = 0;
            for &(start, end, rq, getter) in &calls {
                out.push_str(&code[at..start]);
                out.push_str(&format!("palmline_rq_{getter}({rq})"));
                at = end;
            }
            out.push_str(&code[at..]);
            changed |= !calls.is_empty();
        }
        out.push_str(comment);
        if !last {
            out.push_str(nl);
        }
    }
    flush(&mut out, &mut batch, nl);
    changed.then_some(out)
}

/// Whether `code` names `var[` as a whole identifier.
fn subscripts(code: &str, var: &str) -> bool {
    let needle = format!("{var}[");
    let bytes = code.as_bytes();
    code.match_indices(&needle).any(|(at, _)| at == 0 || !is_ident_byte(bytes[at - 1]))
}

/// Whether the statement `code` (trimmed) only stores to `var[...]` without reading it.
fn only_stores(code: &str, var: &str) -> bool {
    let Some(rest) = code.strip_prefix(var) else { return false };
    if !rest.starts_with('[') || !code.ends_with(';') {
        return false;
    }
    let mut depth = 0usize;
    let mut end = None;
    for (i, b) in rest.bytes().enumerate() {
        match b {
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    end = Some(i + 1);
                    break;
                }
            }
            _ => {}
        }
    }
    let Some(end) = end else { return false };
    let Some(rhs) = rest[end..].trim_start().strip_prefix('=') else { return false };
    !rhs.starts_with('=') && !subscripts(rhs, var)
}

/// `src` with group memory fences around its `groupshared` exchanges (module comment), for
/// a `[WaveSize(32)]` program with no memory barrier of its own whose arrays are read back;
/// `None` for any other.
pub fn fence_group_memory(src: &str) -> Option<String> {
    if !src.contains("[WaveSize(32)]")
        || !src.contains("groupshared ")
        || src.contains("GroupMemoryBarrier")
        || src.contains("AllMemoryBarrier")
        || src.contains("DeviceMemoryBarrier")
    {
        return None;
    }
    let code_of = |line: &str| line.split("//").next().unwrap_or(line).trim().to_owned();
    let mut vars: Vec<String> = Vec::new();
    for line in src.lines() {
        let code = code_of(line);
        if let Some(rest) = code.strip_prefix("groupshared ")
            && rest.ends_with(';')
            && let Some(bracket) = rest.find('[')
            && let Some(var) = rest[..bracket].split_whitespace().last()
            && is_ident(var)
        {
            vars.push(var.to_owned());
        }
    }
    // (only arrays something reads)
    vars.retain(|var| {
        src.lines().map(code_of).any(|c| !c.starts_with("groupshared ") && subscripts(&c, var) && !only_stores(&c, var))
    });
    if vars.is_empty() {
        return None;
    }
    let nl = if src.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out = String::with_capacity(src.len() + 1024);
    let mut depth = 0usize;
    // the statement before ended (`;`, `{`, `}`): a fence may go before this one
    let mut boundary = true;
    let mut fenced = false;
    for (n, raw) in src.split('\n').enumerate() {
        if n > 0 {
            out.push_str(nl);
        }
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let code = code_of(line);
        let touches = depth > 0
            && !code.is_empty()
            && !code.starts_with("groupshared ")
            && vars.iter().any(|v| subscripts(&code, v));
        let indent = &line[..line.len() - line.trim_start().len()];
        // (not between an `if`'s block and its `else`)
        if touches && boundary && !fenced && !code.starts_with("else") {
            out.push_str(indent);
            out.push_str("GroupMemoryBarrier();");
            out.push_str(nl);
        }
        out.push_str(line);
        fenced = false;
        let writes = touches
            && code.ends_with(';')
            && (code.starts_with("Interlocked") || vars.iter().any(|v| code.starts_with(&format!("{v}["))));
        if writes {
            out.push_str(nl);
            out.push_str(indent);
            out.push_str("GroupMemoryBarrier();");
            fenced = true;
        }
        for b in code.bytes() {
            match b {
                b'{' => depth += 1,
                b'}' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        if !code.is_empty() {
            boundary = code.ends_with(';') || code.ends_with('{') || code.ends_with('}');
        }
    }
    Some(out)
}

/// The Intel build's source of `src` (module comment): its reads of a committed hit guarded
/// and its group memory fenced, where it has either; `None` when it has neither.
pub fn intel_variant(src: &str) -> Option<String> {
    let fenced = fence_group_memory(src);
    let base = fenced.as_deref().unwrap_or(src);
    guard_committed(base).or(fenced)
}
