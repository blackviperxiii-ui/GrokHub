import * as THREE from "three";

/** As many changes as the slicer takes, and the part below the first. */
const MAX_ZONES = 65;

export interface PaintedZone {
  from: number;
  color: string;
}

/** A model material that takes its color from the height above the bed, so one
 * draw shows every band whatever way the model is turned. */
export class BandMaterial extends THREE.MeshStandardMaterial {
  private readonly zones = {
    bandCount: { value: 0 },
    bandFrom: { value: new Float32Array(MAX_ZONES) },
    bandColor: { value: Array.from({ length: MAX_ZONES }, () => new THREE.Color()) },
  };

  constructor() {
    super({ metalness: 0.1, roughness: 0.6 });
    this.onBeforeCompile = (shader) => {
      Object.assign(shader.uniforms, this.zones);
      shader.vertexShader = shader.vertexShader
        .replace("#include <common>", "#include <common>\nvarying float vBedHeight;")
        .replace("#include <begin_vertex>", "#include <begin_vertex>\nvBedHeight = (modelMatrix * vec4(transformed, 1.0)).z;");
      shader.fragmentShader = shader.fragmentShader
        .replace("#include <common>", `#include <common>
varying float vBedHeight;
uniform int bandCount;
uniform float bandFrom[${MAX_ZONES}];
uniform vec3 bandColor[${MAX_ZONES}];`)
        .replace("#include <color_fragment>", `#include <color_fragment>
for (int i = 0; i < ${MAX_ZONES}; i++) {
  if (i >= bandCount) break;
  if (vBedHeight >= bandFrom[i]) diffuseColor.rgb = bandColor[i];
}`);
    };
    this.customProgramCacheKey = () => "color-bands";
  }

  /** Zones from the bed up. None leaves the material's own color. */
  paint(zones: PaintedZone[]): void {
    const shown = zones.slice(0, MAX_ZONES);
    this.zones.bandCount.value = shown.length;
    shown.forEach(({ from, color }, i) => {
      // The lowest one also covers what a rounding error puts under the bed.
      this.zones.bandFrom.value[i] = i === 0 ? -1e6 : from;
      this.zones.bandColor.value[i].set(color);
    });
  }

  /** What is painted now, for tests: the shader itself needs a GPU. */
  painted(): PaintedZone[] {
    return Array.from({ length: this.zones.bandCount.value }, (_, i) => ({
      from: this.zones.bandFrom.value[i], color: `#${this.zones.bandColor.value[i].getHexString()}`,
    }));
  }
}
