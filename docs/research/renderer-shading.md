# Renderer shading

English | [简体中文](renderer-shading.zh.md)

Sources behind records D19 to D22 in `design.md`.

## Materials and BRDF (D19)

- Filament, "Physically Based Rendering in Filament": GGX, height-correlated Smith visibility, anisotropic GGX with a bent normal for anisotropic image-based lighting, Kelemen clear coat, energy compensation. https://google.github.io/filament/Filament.html
- C. Fdez-Agüera, "A Multiple-Scattering Microfacet Model for Real-Time Image-based Lighting", JCGT 8(1), 2019. The DFG table and energy compensation used in `shade.wgsl`. https://jcgt.org/published/0008/01/03/
- I. Quilez, gradient noise with analytic derivatives, used for bump without extra samples. https://iquilezles.org/articles/gradientnoise/

## Shadows (D20)

- WebGPU specification: `depth32float` 2D-array textures, `texture_depth_2d_array` and comparison samplers are core. https://www.w3.org/TR/webgpu/
- luma.gl and deck.gl run cascaded shadow maps on WebGPU with a `depth32float` array, so the approach needs no optional feature.

## Image-based lighting (D21)

- B. Karis, "Real Shading in Unreal Engine 4", SIGGRAPH 2013: split-sum approximation and GGX prefiltering. https://blog.selfshadow.com/publications/s2013-shading-course/
- R. Ramamoorthi and P. Hanrahan, "An Efficient Representation for Irradiance Environment Maps", SIGGRAPH 2001: 9-coefficient spherical harmonics for irradiance.
- S. Lagarde and C. de Rousiers, "Moving Frostbite to PBR", 2014: specular occlusion from ambient occlusion.
- Poly Haven: CC0 HDR environments and the API `make env-assets` uses. https://polyhaven.com/hdris, https://api.polyhaven.com

## Ambient occlusion and tone mapping (D22)

- J. Jimenez et al., "Practical Real-Time Strategies for Accurate Indirect Occlusion", SIGGRAPH 2016 (GTAO), and Intel's XeGTAO implementation. https://github.com/GameTechDev/XeGTAO
- Khronos PBR Neutral tone mapper: specification and reference code. https://github.com/KhronosGroup/ToneMapping/tree/main/PBR_Neutral
