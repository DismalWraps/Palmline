// ray_safe.hlsli: a ray as a ray query may be given it. One whose origin or direction is no number,
// infinite or past 1e10 from 0, or whose direction goes nowhere (no coordinate past 1e-20), divides by
// zero or by infinity at every box of a structure and can send a card through a whole structure: it
// becomes one of no length at the origin, which meets nothing. The translator's own queries are not
// traced for such a ray (`crates/palmline-shader/src/emit/lower/rayquery.rs` `emit_ray_valid`).
#ifndef RAY_SAFE_HLSLI
#define RAY_SAFE_HLSLI
RayDesc ray_safe(RayDesc ray)
{
    const bool there = all(abs(ray.Origin) <= 1e10f) && !any(isnan(ray.Origin));
    const bool goes = all(abs(ray.Direction) <= 1e10f) && !any(isnan(ray.Direction))
        && any(abs(ray.Direction) > 1e-20f);
    if (!(there && goes))
    {
        ray.Origin = float3(0.0f, 0.0f, 0.0f);
        ray.TMin = 0.0f;
        ray.Direction = float3(0.0f, 0.0f, 1.0f);
        ray.TMax = 0.0f;
    }
    return ray;
}
#endif
