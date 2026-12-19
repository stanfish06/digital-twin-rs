# 渲染器着色

[English](renderer-shading.md) | 简体中文

[设计决策](../design.zh.md) 中 D19 至 D22 的参考来源。

## 材质与 BRDF（D19）

- Filament，《Physically Based Rendering in Filament》：GGX、高度相关的 Smith 可见性、使用弯曲法线的各向异性 GGX 图像光照、Kelemen 清漆层、能量补偿。https://google.github.io/filament/Filament.html
- C. Fdez-Agüera，《A Multiple-Scattering Microfacet Model for Real-Time Image-based Lighting》，JCGT 8(1)，2019。`shade.wgsl` 中使用的 DFG 表及能量补偿。https://jcgt.org/published/0008/01/03/
- I. Quilez，具有解析导数的梯度噪声，用于生成凹凸效果，无需额外采样。https://iquilezles.org/articles/gradientnoise/

## 阴影（D20）

- WebGPU 规范：`depth32float` 二维数组纹理、`texture_depth_2d_array` 和比较采样器均属核心功能。https://www.w3.org/TR/webgpu/
- luma.gl 和 deck.gl 在 WebGPU 上使用 `depth32float` 数组实现级联阴影贴图，因此此方法无需可选功能。

## 基于图像的光照（D21）

- B. Karis，《Real Shading in Unreal Engine 4》，SIGGRAPH 2013：分裂求和近似及 GGX 预过滤。https://blog.selfshadow.com/publications/s2013-shading-course/
- R. Ramamoorthi 和 P. Hanrahan，《An Efficient Representation for Irradiance Environment Maps》，SIGGRAPH 2001：使用 9 个球谐系数表示辐照度。
- S. Lagarde 和 C. de Rousiers，《Moving Frostbite to PBR》，2014：根据环境光遮蔽计算镜面遮蔽。
- Poly Haven：CC0 HDR 环境图及 make env-assets 使用的 API。https://polyhaven.com/hdris，https://api.polyhaven.com

## 环境光遮蔽与色调映射（D22）

- J. Jimenez 等，《Practical Real-Time Strategies for Accurate Indirect Occlusion》，SIGGRAPH 2016（GTAO），及 Intel 的 XeGTAO 实现。https://github.com/GameTechDev/XeGTAO
- Khronos PBR Neutral 色调映射器：规范及参考代码。https://github.com/KhronosGroup/ToneMapping/tree/main/PBR_Neutral
