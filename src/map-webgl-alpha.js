// Workaround for a Linux WebKitGTK / Mesa / ANGLE WebGL 2 bug affecting legacy unsized `gl.ALPHA` textures.
// MapLibre GL JS 6.x still uses `gl.ALPHA` in only two places:
//   - `tile.glyphAtlasTexture` (SDF font glyphs sampled via `.a` in symbol_sdf / symbol_text_and_icon shaders)
//   - `LineAtlas` (dashed line SDF patterns sampled via `.a` in line_sdf / line_gradient_sdf shaders)
// On affected drivers, `gl.ALPHA` uploads can lose their (0, 0, 0, R) swizzle so `.a` reads 1.0 everywhere,
// rendering place names as solid black boxes and dashed zone outlines as solid lines.
// By the WebGL 2 / OpenGL ES 3.0 spec, sampling `gl.ALPHA` returns (0, 0, 0, A); uploading as sized
// `gl.RGBA8` / `gl.RGBA` with (0, 0, 0, A) is spec-equivalent and avoids the driver bug.

const patchedPrototypes = new WeakSet();

/**
 * Converts a 1-channel `gl.ALPHA` `UNSIGNED_BYTE` image buffer into a tightly packed
 * `gl.RGBA` `Uint8Array` where each pixel is `(0, 0, 0, alpha)`.
 * Pure helper exported for unit testing.
 *
 * @param {ArrayBufferView} srcData
 * @param {number} width
 * @param {number} height
 * @param {number} [srcOffset=0]
 * @param {number} [align=4]
 * @returns {Uint8Array}
 */
export function alphaBytesToRgba(srcData, width, height, srcOffset = 0, align = 4) {
  const bytes = srcData instanceof Uint8Array
    ? srcData
    : new Uint8Array(srcData.buffer, srcData.byteOffset, srcData.byteLength);
  const pixelCount = width * height;
  const rgba = new Uint8Array(pixelCount * 4);
  if (bytes.length - srcOffset === pixelCount) {
    for (let i = 0; i < pixelCount; i++) {
      rgba[i * 4 + 3] = bytes[srcOffset + i];
    }
    return rgba;
  }
  const safeAlign = align > 0 ? align : 4;
  const rowStride = Math.ceil(width / safeAlign) * safeAlign;
  for (let y = 0; y < height; y++) {
    const srcRow = srcOffset + y * rowStride;
    const dstRow = y * width * 4;
    for (let x = 0; x < width; x++) {
      rgba[dstRow + x * 4 + 3] = bytes[srcRow + x];
    }
  }
  return rgba;
}

function callWithRgbaAlignment(gl, width, align, fn) {
  // RGBA rows are `width * 4` bytes (always 4-byte aligned, but not 8-byte aligned for odd widths).
  const needsOverride = align > 4 && (width & 1) !== 0;
  if (needsOverride) gl.pixelStorei(gl.UNPACK_ALIGNMENT, 4);
  try {
    return fn();
  } finally {
    if (needsOverride) gl.pixelStorei(gl.UNPACK_ALIGNMENT, align);
  }
}

/**
 * Patches `WebGL2RenderingContext.prototype` (idempotently) so `gl.ALPHA` + `gl.UNSIGNED_BYTE`
 * `texImage2D` / `texSubImage2D` uploads are transparently stored as sized `gl.RGBA8` / `gl.RGBA`
 * textures containing `(0, 0, 0, A)`.
 *
 * @param {object} proto
 */
export function patchWebgl2AlphaTextures(proto) {
  if (!proto || patchedPrototypes.has(proto)) return;
  const origTexImage2D = proto.texImage2D;
  const origTexSubImage2D = proto.texSubImage2D;
  if (typeof origTexImage2D !== 'function' || typeof origTexSubImage2D !== 'function') return;
  patchedPrototypes.add(proto);

  proto.texImage2D = function texImage2D(...args) {
    if (args.length >= 9 && args[2] === this.ALPHA && args[6] === this.ALPHA && args[7] === this.UNSIGNED_BYTE) {
      const [target, level, , width, height, border, , type, srcData] = args;
      const srcOffset = args[9] || 0;
      if (srcData == null) {
        return origTexImage2D.call(this, target, level, this.RGBA8, width, height, border, this.RGBA, type, null);
      }
      if (ArrayBuffer.isView(srcData)) {
        const align = this.getParameter(this.UNPACK_ALIGNMENT) || 4;
        const rgba = alphaBytesToRgba(srcData, width, height, srcOffset, align);
        return callWithRgbaAlignment(this, width, align, () =>
          origTexImage2D.call(this, target, level, this.RGBA8, width, height, border, this.RGBA, type, rgba)
        );
      }
    }
    return origTexImage2D.apply(this, args);
  };

  proto.texSubImage2D = function texSubImage2D(...args) {
    if (
      args.length >= 9
      && args[6] === this.ALPHA
      && args[7] === this.UNSIGNED_BYTE
      && ArrayBuffer.isView(args[8])
    ) {
      const [target, level, xoffset, yoffset, width, height, , type, srcData] = args;
      const srcOffset = args[9] || 0;
      const align = this.getParameter(this.UNPACK_ALIGNMENT) || 4;
      const rgba = alphaBytesToRgba(srcData, width, height, srcOffset, align);
      return callWithRgbaAlignment(this, width, align, () =>
        origTexSubImage2D.call(this, target, level, xoffset, yoffset, width, height, this.RGBA, type, rgba)
      );
    }
    return origTexSubImage2D.apply(this, args);
  };
}
