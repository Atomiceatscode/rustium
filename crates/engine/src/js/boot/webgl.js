(function (N, global, T) {
'use strict';
// WebGL. This part only runs once a page uses it. `T` has what the other
// parts share.
const { Object, Reflect, Map, WeakMap, TypeError, Event, setTimeout, secret, SECRET, expose, extend, error, need, dictionary, call,
  isView, canvasOf, contextOf, offscreen, OffscreenCanvas, ImageData, imageBytes, ImageBitmap } = T;

// Names and their values in hexadecimal.
const ONE = `DEPTH_BUFFER_BIT:100 STENCIL_BUFFER_BIT:400 COLOR_BUFFER_BIT:4000 POINTS:0 LINES:1 LINE_LOOP:2 LINE_STRIP:3 TRIANGLES:4 TRIANGLE_STRIP:5
  TRIANGLE_FAN:6 ZERO:0 ONE:1 SRC_COLOR:300 ONE_MINUS_SRC_COLOR:301 SRC_ALPHA:302 ONE_MINUS_SRC_ALPHA:303 DST_ALPHA:304 ONE_MINUS_DST_ALPHA:305
  DST_COLOR:306 ONE_MINUS_DST_COLOR:307 SRC_ALPHA_SATURATE:308 FUNC_ADD:8006 BLEND_EQUATION:8009 BLEND_EQUATION_RGB:8009 BLEND_EQUATION_ALPHA:883d
  FUNC_SUBTRACT:800a FUNC_REVERSE_SUBTRACT:800b BLEND_DST_RGB:80c8 BLEND_SRC_RGB:80c9 BLEND_DST_ALPHA:80ca BLEND_SRC_ALPHA:80cb CONSTANT_COLOR:8001
  ONE_MINUS_CONSTANT_COLOR:8002 CONSTANT_ALPHA:8003 ONE_MINUS_CONSTANT_ALPHA:8004 BLEND_COLOR:8005 ARRAY_BUFFER:8892 ELEMENT_ARRAY_BUFFER:8893
  ARRAY_BUFFER_BINDING:8894 ELEMENT_ARRAY_BUFFER_BINDING:8895 STREAM_DRAW:88e0 STATIC_DRAW:88e4 DYNAMIC_DRAW:88e8 BUFFER_SIZE:8764 BUFFER_USAGE:8765
  CURRENT_VERTEX_ATTRIB:8626 FRONT:404 BACK:405 FRONT_AND_BACK:408 CULL_FACE:b44 BLEND:be2 DITHER:bd0 STENCIL_TEST:b90 DEPTH_TEST:b71 SCISSOR_TEST:c11
  POLYGON_OFFSET_FILL:8037 SAMPLE_ALPHA_TO_COVERAGE:809e SAMPLE_COVERAGE:80a0 NO_ERROR:0 INVALID_ENUM:500 INVALID_VALUE:501 INVALID_OPERATION:502
  OUT_OF_MEMORY:505 CW:900 CCW:901 LINE_WIDTH:b21 ALIASED_POINT_SIZE_RANGE:846d ALIASED_LINE_WIDTH_RANGE:846e CULL_FACE_MODE:b45 FRONT_FACE:b46
  DEPTH_RANGE:b70 DEPTH_WRITEMASK:b72 DEPTH_CLEAR_VALUE:b73 DEPTH_FUNC:b74 STENCIL_CLEAR_VALUE:b91 STENCIL_FUNC:b92 STENCIL_FAIL:b94
  STENCIL_PASS_DEPTH_FAIL:b95 STENCIL_PASS_DEPTH_PASS:b96 STENCIL_REF:b97 STENCIL_VALUE_MASK:b93 STENCIL_WRITEMASK:b98 STENCIL_BACK_FUNC:8800
  STENCIL_BACK_FAIL:8801 STENCIL_BACK_PASS_DEPTH_FAIL:8802 STENCIL_BACK_PASS_DEPTH_PASS:8803 STENCIL_BACK_REF:8ca3 STENCIL_BACK_VALUE_MASK:8ca4
  STENCIL_BACK_WRITEMASK:8ca5 VIEWPORT:ba2 SCISSOR_BOX:c10 COLOR_CLEAR_VALUE:c22 COLOR_WRITEMASK:c23 UNPACK_ALIGNMENT:cf5 PACK_ALIGNMENT:d05
  MAX_TEXTURE_SIZE:d33 MAX_VIEWPORT_DIMS:d3a SUBPIXEL_BITS:d50 RED_BITS:d52 GREEN_BITS:d53 BLUE_BITS:d54 ALPHA_BITS:d55 DEPTH_BITS:d56 STENCIL_BITS:d57
  POLYGON_OFFSET_UNITS:2a00 POLYGON_OFFSET_FACTOR:8038 TEXTURE_BINDING_2D:8069 SAMPLE_BUFFERS:80a8 SAMPLES:80a9 SAMPLE_COVERAGE_VALUE:80aa
  SAMPLE_COVERAGE_INVERT:80ab COMPRESSED_TEXTURE_FORMATS:86a3 DONT_CARE:1100 FASTEST:1101 NICEST:1102 GENERATE_MIPMAP_HINT:8192 BYTE:1400
  UNSIGNED_BYTE:1401 SHORT:1402 UNSIGNED_SHORT:1403 INT:1404 UNSIGNED_INT:1405 FLOAT:1406 DEPTH_COMPONENT:1902 ALPHA:1906 RGB:1907 RGBA:1908
  LUMINANCE:1909 LUMINANCE_ALPHA:190a UNSIGNED_SHORT_4_4_4_4:8033 UNSIGNED_SHORT_5_5_5_1:8034 UNSIGNED_SHORT_5_6_5:8363 FRAGMENT_SHADER:8b30
  VERTEX_SHADER:8b31 MAX_VERTEX_ATTRIBS:8869 MAX_VERTEX_UNIFORM_VECTORS:8dfb MAX_VARYING_VECTORS:8dfc MAX_COMBINED_TEXTURE_IMAGE_UNITS:8b4d
  MAX_VERTEX_TEXTURE_IMAGE_UNITS:8b4c MAX_TEXTURE_IMAGE_UNITS:8872 MAX_FRAGMENT_UNIFORM_VECTORS:8dfd SHADER_TYPE:8b4f DELETE_STATUS:8b80
  LINK_STATUS:8b82 VALIDATE_STATUS:8b83 ATTACHED_SHADERS:8b85 ACTIVE_UNIFORMS:8b86 ACTIVE_ATTRIBUTES:8b89 SHADING_LANGUAGE_VERSION:8b8c
  CURRENT_PROGRAM:8b8d NEVER:200 LESS:201 EQUAL:202 LEQUAL:203 GREATER:204 NOTEQUAL:205 GEQUAL:206 ALWAYS:207 KEEP:1e00 REPLACE:1e01 INCR:1e02 DECR:1e03
  INVERT:150a INCR_WRAP:8507 DECR_WRAP:8508 VENDOR:1f00 RENDERER:1f01 VERSION:1f02 NEAREST:2600 LINEAR:2601 NEAREST_MIPMAP_NEAREST:2700
  LINEAR_MIPMAP_NEAREST:2701 NEAREST_MIPMAP_LINEAR:2702 LINEAR_MIPMAP_LINEAR:2703 TEXTURE_MAG_FILTER:2800 TEXTURE_MIN_FILTER:2801 TEXTURE_WRAP_S:2802
  TEXTURE_WRAP_T:2803 TEXTURE_2D:de1 TEXTURE:1702 TEXTURE_CUBE_MAP:8513 TEXTURE_BINDING_CUBE_MAP:8514 TEXTURE_CUBE_MAP_POSITIVE_X:8515
  TEXTURE_CUBE_MAP_NEGATIVE_X:8516 TEXTURE_CUBE_MAP_POSITIVE_Y:8517 TEXTURE_CUBE_MAP_NEGATIVE_Y:8518 TEXTURE_CUBE_MAP_POSITIVE_Z:8519
  TEXTURE_CUBE_MAP_NEGATIVE_Z:851a MAX_CUBE_MAP_TEXTURE_SIZE:851c TEXTURE0:84c0 TEXTURE1:84c1 TEXTURE2:84c2 TEXTURE3:84c3 TEXTURE4:84c4 TEXTURE5:84c5
  TEXTURE6:84c6 TEXTURE7:84c7 TEXTURE8:84c8 TEXTURE9:84c9 TEXTURE10:84ca TEXTURE11:84cb TEXTURE12:84cc TEXTURE13:84cd TEXTURE14:84ce TEXTURE15:84cf
  TEXTURE16:84d0 TEXTURE17:84d1 TEXTURE18:84d2 TEXTURE19:84d3 TEXTURE20:84d4 TEXTURE21:84d5 TEXTURE22:84d6 TEXTURE23:84d7 TEXTURE24:84d8 TEXTURE25:84d9
  TEXTURE26:84da TEXTURE27:84db TEXTURE28:84dc TEXTURE29:84dd TEXTURE30:84de TEXTURE31:84df ACTIVE_TEXTURE:84e0 REPEAT:2901 CLAMP_TO_EDGE:812f
  MIRRORED_REPEAT:8370 FLOAT_VEC2:8b50 FLOAT_VEC3:8b51 FLOAT_VEC4:8b52 INT_VEC2:8b53 INT_VEC3:8b54 INT_VEC4:8b55 BOOL:8b56 BOOL_VEC2:8b57 BOOL_VEC3:8b58
  BOOL_VEC4:8b59 FLOAT_MAT2:8b5a FLOAT_MAT3:8b5b FLOAT_MAT4:8b5c SAMPLER_2D:8b5e SAMPLER_CUBE:8b60 VERTEX_ATTRIB_ARRAY_ENABLED:8622
  VERTEX_ATTRIB_ARRAY_SIZE:8623 VERTEX_ATTRIB_ARRAY_STRIDE:8624 VERTEX_ATTRIB_ARRAY_TYPE:8625 VERTEX_ATTRIB_ARRAY_NORMALIZED:886a
  VERTEX_ATTRIB_ARRAY_POINTER:8645 VERTEX_ATTRIB_ARRAY_BUFFER_BINDING:889f IMPLEMENTATION_COLOR_READ_TYPE:8b9a IMPLEMENTATION_COLOR_READ_FORMAT:8b9b
  COMPILE_STATUS:8b81 LOW_FLOAT:8df0 MEDIUM_FLOAT:8df1 HIGH_FLOAT:8df2 LOW_INT:8df3 MEDIUM_INT:8df4 HIGH_INT:8df5 FRAMEBUFFER:8d40 RENDERBUFFER:8d41
  RGBA4:8056 RGB5_A1:8057 RGBA8:8058 RGB565:8d62 DEPTH_COMPONENT16:81a5 STENCIL_INDEX8:8d48 DEPTH_STENCIL:84f9 RENDERBUFFER_WIDTH:8d42
  RENDERBUFFER_HEIGHT:8d43 RENDERBUFFER_INTERNAL_FORMAT:8d44 RENDERBUFFER_RED_SIZE:8d50 RENDERBUFFER_GREEN_SIZE:8d51 RENDERBUFFER_BLUE_SIZE:8d52
  RENDERBUFFER_ALPHA_SIZE:8d53 RENDERBUFFER_DEPTH_SIZE:8d54 RENDERBUFFER_STENCIL_SIZE:8d55 FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE:8cd0
  FRAMEBUFFER_ATTACHMENT_OBJECT_NAME:8cd1 FRAMEBUFFER_ATTACHMENT_TEXTURE_LEVEL:8cd2 FRAMEBUFFER_ATTACHMENT_TEXTURE_CUBE_MAP_FACE:8cd3
  COLOR_ATTACHMENT0:8ce0 DEPTH_ATTACHMENT:8d00 STENCIL_ATTACHMENT:8d20 DEPTH_STENCIL_ATTACHMENT:821a NONE:0 FRAMEBUFFER_COMPLETE:8cd5
  FRAMEBUFFER_INCOMPLETE_ATTACHMENT:8cd6 FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT:8cd7 FRAMEBUFFER_INCOMPLETE_DIMENSIONS:8cd9
  FRAMEBUFFER_UNSUPPORTED:8cdd FRAMEBUFFER_BINDING:8ca6 RENDERBUFFER_BINDING:8ca7 MAX_RENDERBUFFER_SIZE:84e8 INVALID_FRAMEBUFFER_OPERATION:506
  UNPACK_FLIP_Y_WEBGL:9240 UNPACK_PREMULTIPLY_ALPHA_WEBGL:9241 CONTEXT_LOST_WEBGL:9242 UNPACK_COLORSPACE_CONVERSION_WEBGL:9243
  BROWSER_DEFAULT_WEBGL:9244`;
const TWO = `READ_BUFFER:c02 UNPACK_ROW_LENGTH:cf2 UNPACK_SKIP_ROWS:cf3 UNPACK_SKIP_PIXELS:cf4 PACK_ROW_LENGTH:d02 PACK_SKIP_ROWS:d03 PACK_SKIP_PIXELS:d04
  COLOR:1800 DEPTH:1801 STENCIL:1802 RED:1903 RGB8:8051 RGB10_A2:8059 TEXTURE_BINDING_3D:806a UNPACK_SKIP_IMAGES:806d UNPACK_IMAGE_HEIGHT:806e
  TEXTURE_3D:806f TEXTURE_WRAP_R:8072 MAX_3D_TEXTURE_SIZE:8073 UNSIGNED_INT_2_10_10_10_REV:8368 MAX_ELEMENTS_VERTICES:80e8 MAX_ELEMENTS_INDICES:80e9
  TEXTURE_MIN_LOD:813a TEXTURE_MAX_LOD:813b TEXTURE_BASE_LEVEL:813c TEXTURE_MAX_LEVEL:813d MIN:8007 MAX:8008 DEPTH_COMPONENT24:81a6
  MAX_TEXTURE_LOD_BIAS:84fd TEXTURE_COMPARE_MODE:884c TEXTURE_COMPARE_FUNC:884d CURRENT_QUERY:8865 QUERY_RESULT:8866 QUERY_RESULT_AVAILABLE:8867
  STREAM_READ:88e1 STREAM_COPY:88e2 STATIC_READ:88e5 STATIC_COPY:88e6 DYNAMIC_READ:88e9 DYNAMIC_COPY:88ea MAX_DRAW_BUFFERS:8824 DRAW_BUFFER0:8825
  DRAW_BUFFER1:8826 DRAW_BUFFER2:8827 DRAW_BUFFER3:8828 DRAW_BUFFER4:8829 DRAW_BUFFER5:882a DRAW_BUFFER6:882b DRAW_BUFFER7:882c DRAW_BUFFER8:882d
  DRAW_BUFFER9:882e DRAW_BUFFER10:882f DRAW_BUFFER11:8830 DRAW_BUFFER12:8831 DRAW_BUFFER13:8832 DRAW_BUFFER14:8833 DRAW_BUFFER15:8834
  MAX_FRAGMENT_UNIFORM_COMPONENTS:8b49 MAX_VERTEX_UNIFORM_COMPONENTS:8b4a SAMPLER_3D:8b5f SAMPLER_2D_SHADOW:8b62 FRAGMENT_SHADER_DERIVATIVE_HINT:8b8b
  PIXEL_PACK_BUFFER:88eb PIXEL_UNPACK_BUFFER:88ec PIXEL_PACK_BUFFER_BINDING:88ed PIXEL_UNPACK_BUFFER_BINDING:88ef FLOAT_MAT2x3:8b65 FLOAT_MAT2x4:8b66
  FLOAT_MAT3x2:8b67 FLOAT_MAT3x4:8b68 FLOAT_MAT4x2:8b69 FLOAT_MAT4x3:8b6a SRGB:8c40 SRGB8:8c41 SRGB8_ALPHA8:8c43 COMPARE_REF_TO_TEXTURE:884e
  RGBA32F:8814 RGB32F:8815 RGBA16F:881a RGB16F:881b VERTEX_ATTRIB_ARRAY_INTEGER:88fd MAX_ARRAY_TEXTURE_LAYERS:88ff MIN_PROGRAM_TEXEL_OFFSET:8904
  MAX_PROGRAM_TEXEL_OFFSET:8905 MAX_VARYING_COMPONENTS:8b4b TEXTURE_2D_ARRAY:8c1a TEXTURE_BINDING_2D_ARRAY:8c1d R11F_G11F_B10F:8c3a
  UNSIGNED_INT_10F_11F_11F_REV:8c3b RGB9_E5:8c3d UNSIGNED_INT_5_9_9_9_REV:8c3e TRANSFORM_FEEDBACK_BUFFER_MODE:8c7f
  MAX_TRANSFORM_FEEDBACK_SEPARATE_COMPONENTS:8c80 TRANSFORM_FEEDBACK_VARYINGS:8c83 TRANSFORM_FEEDBACK_BUFFER_START:8c84
  TRANSFORM_FEEDBACK_BUFFER_SIZE:8c85 TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN:8c88 RASTERIZER_DISCARD:8c89
  MAX_TRANSFORM_FEEDBACK_INTERLEAVED_COMPONENTS:8c8a MAX_TRANSFORM_FEEDBACK_SEPARATE_ATTRIBS:8c8b INTERLEAVED_ATTRIBS:8c8c SEPARATE_ATTRIBS:8c8d
  TRANSFORM_FEEDBACK_BUFFER:8c8e TRANSFORM_FEEDBACK_BUFFER_BINDING:8c8f RGBA32UI:8d70 RGB32UI:8d71 RGBA16UI:8d76 RGB16UI:8d77 RGBA8UI:8d7c RGB8UI:8d7d
  RGBA32I:8d82 RGB32I:8d83 RGBA16I:8d88 RGB16I:8d89 RGBA8I:8d8e RGB8I:8d8f RED_INTEGER:8d94 RGB_INTEGER:8d98 RGBA_INTEGER:8d99 SAMPLER_2D_ARRAY:8dc1
  SAMPLER_2D_ARRAY_SHADOW:8dc4 SAMPLER_CUBE_SHADOW:8dc5 UNSIGNED_INT_VEC2:8dc6 UNSIGNED_INT_VEC3:8dc7 UNSIGNED_INT_VEC4:8dc8 INT_SAMPLER_2D:8dca
  INT_SAMPLER_3D:8dcb INT_SAMPLER_CUBE:8dcc INT_SAMPLER_2D_ARRAY:8dcf UNSIGNED_INT_SAMPLER_2D:8dd2 UNSIGNED_INT_SAMPLER_3D:8dd3
  UNSIGNED_INT_SAMPLER_CUBE:8dd4 UNSIGNED_INT_SAMPLER_2D_ARRAY:8dd7 DEPTH_COMPONENT32F:8cac DEPTH32F_STENCIL8:8cad FLOAT_32_UNSIGNED_INT_24_8_REV:8dad
  FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING:8210 FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE:8211 FRAMEBUFFER_ATTACHMENT_RED_SIZE:8212
  FRAMEBUFFER_ATTACHMENT_GREEN_SIZE:8213 FRAMEBUFFER_ATTACHMENT_BLUE_SIZE:8214 FRAMEBUFFER_ATTACHMENT_ALPHA_SIZE:8215
  FRAMEBUFFER_ATTACHMENT_DEPTH_SIZE:8216 FRAMEBUFFER_ATTACHMENT_STENCIL_SIZE:8217 FRAMEBUFFER_DEFAULT:8218 UNSIGNED_INT_24_8:84fa DEPTH24_STENCIL8:88f0
  UNSIGNED_NORMALIZED:8c17 DRAW_FRAMEBUFFER_BINDING:8ca6 READ_FRAMEBUFFER:8ca8 DRAW_FRAMEBUFFER:8ca9 READ_FRAMEBUFFER_BINDING:8caa
  RENDERBUFFER_SAMPLES:8cab FRAMEBUFFER_ATTACHMENT_TEXTURE_LAYER:8cd4 MAX_COLOR_ATTACHMENTS:8cdf COLOR_ATTACHMENT1:8ce1 COLOR_ATTACHMENT2:8ce2
  COLOR_ATTACHMENT3:8ce3 COLOR_ATTACHMENT4:8ce4 COLOR_ATTACHMENT5:8ce5 COLOR_ATTACHMENT6:8ce6 COLOR_ATTACHMENT7:8ce7 COLOR_ATTACHMENT8:8ce8
  COLOR_ATTACHMENT9:8ce9 COLOR_ATTACHMENT10:8cea COLOR_ATTACHMENT11:8ceb COLOR_ATTACHMENT12:8cec COLOR_ATTACHMENT13:8ced COLOR_ATTACHMENT14:8cee
  COLOR_ATTACHMENT15:8cef FRAMEBUFFER_INCOMPLETE_MULTISAMPLE:8d56 MAX_SAMPLES:8d57 HALF_FLOAT:140b RG:8227 RG_INTEGER:8228 R8:8229 RG8:822b R16F:822d
  R32F:822e RG16F:822f RG32F:8230 R8I:8231 R8UI:8232 R16I:8233 R16UI:8234 R32I:8235 R32UI:8236 RG8I:8237 RG8UI:8238 RG16I:8239 RG16UI:823a RG32I:823b
  RG32UI:823c VERTEX_ARRAY_BINDING:85b5 R8_SNORM:8f94 RG8_SNORM:8f95 RGB8_SNORM:8f96 RGBA8_SNORM:8f97 SIGNED_NORMALIZED:8f9c COPY_READ_BUFFER:8f36
  COPY_WRITE_BUFFER:8f37 COPY_READ_BUFFER_BINDING:8f36 COPY_WRITE_BUFFER_BINDING:8f37 UNIFORM_BUFFER:8a11 UNIFORM_BUFFER_BINDING:8a28
  UNIFORM_BUFFER_START:8a29 UNIFORM_BUFFER_SIZE:8a2a MAX_VERTEX_UNIFORM_BLOCKS:8a2b MAX_FRAGMENT_UNIFORM_BLOCKS:8a2d MAX_COMBINED_UNIFORM_BLOCKS:8a2e
  MAX_UNIFORM_BUFFER_BINDINGS:8a2f MAX_UNIFORM_BLOCK_SIZE:8a30 MAX_COMBINED_VERTEX_UNIFORM_COMPONENTS:8a31 MAX_COMBINED_FRAGMENT_UNIFORM_COMPONENTS:8a33
  UNIFORM_BUFFER_OFFSET_ALIGNMENT:8a34 ACTIVE_UNIFORM_BLOCKS:8a36 UNIFORM_TYPE:8a37 UNIFORM_SIZE:8a38 UNIFORM_BLOCK_INDEX:8a3a UNIFORM_OFFSET:8a3b
  UNIFORM_ARRAY_STRIDE:8a3c UNIFORM_MATRIX_STRIDE:8a3d UNIFORM_IS_ROW_MAJOR:8a3e UNIFORM_BLOCK_BINDING:8a3f UNIFORM_BLOCK_DATA_SIZE:8a40
  UNIFORM_BLOCK_ACTIVE_UNIFORMS:8a42 UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES:8a43 UNIFORM_BLOCK_REFERENCED_BY_VERTEX_SHADER:8a44
  UNIFORM_BLOCK_REFERENCED_BY_FRAGMENT_SHADER:8a46 INVALID_INDEX:ffffffff MAX_VERTEX_OUTPUT_COMPONENTS:9122 MAX_FRAGMENT_INPUT_COMPONENTS:9125
  MAX_SERVER_WAIT_TIMEOUT:9111 OBJECT_TYPE:9112 SYNC_CONDITION:9113 SYNC_STATUS:9114 SYNC_FLAGS:9115 SYNC_FENCE:9116 SYNC_GPU_COMMANDS_COMPLETE:9117
  UNSIGNALED:9118 SIGNALED:9119 ALREADY_SIGNALED:911a TIMEOUT_EXPIRED:911b CONDITION_SATISFIED:911c WAIT_FAILED:911d SYNC_FLUSH_COMMANDS_BIT:1
  VERTEX_ATTRIB_ARRAY_DIVISOR:88fe ANY_SAMPLES_PASSED:8c2f ANY_SAMPLES_PASSED_CONSERVATIVE:8d6a SAMPLER_BINDING:8919 RGB10_A2UI:906f
  INT_2_10_10_10_REV:8d9f TRANSFORM_FEEDBACK:8e22 TRANSFORM_FEEDBACK_PAUSED:8e23 TRANSFORM_FEEDBACK_ACTIVE:8e24 TRANSFORM_FEEDBACK_BINDING:8e25
  TEXTURE_IMMUTABLE_FORMAT:912f MAX_ELEMENT_INDEX:8d6b TEXTURE_IMMUTABLE_LEVELS:82df MAX_CLIENT_WAIT_TIMEOUT_WEBGL:9247`;
const CONSTANTS = {
  ANGLE_instanced_arrays: 'VERTEX_ATTRIB_ARRAY_DIVISOR_ANGLE:88fe',
  EXT_blend_minmax: 'MIN_EXT:8007 MAX_EXT:8008',
  EXT_clip_control: `LOWER_LEFT_EXT:8ca1 UPPER_LEFT_EXT:8ca2 NEGATIVE_ONE_TO_ONE_EXT:935e ZERO_TO_ONE_EXT:935f CLIP_ORIGIN_EXT:935c CLIP_DEPTH_MODE_EXT:935d`,
  EXT_color_buffer_half_float: 'RGBA16F_EXT:881a RGB16F_EXT:881b FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE_EXT:8211 UNSIGNED_NORMALIZED_EXT:8c17',
  EXT_depth_clamp: 'DEPTH_CLAMP_EXT:864f',
  EXT_disjoint_timer_query: `QUERY_COUNTER_BITS_EXT:8864 CURRENT_QUERY_EXT:8865 QUERY_RESULT_EXT:8866 QUERY_RESULT_AVAILABLE_EXT:8867 TIME_ELAPSED_EXT:88bf
    TIMESTAMP_EXT:8e28 GPU_DISJOINT_EXT:8fbb`,
  EXT_disjoint_timer_query_webgl2: 'QUERY_COUNTER_BITS_EXT:8864 TIME_ELAPSED_EXT:88bf TIMESTAMP_EXT:8e28 GPU_DISJOINT_EXT:8fbb',
  EXT_polygon_offset_clamp: 'POLYGON_OFFSET_CLAMP_EXT:8e1b',
  EXT_sRGB: 'SRGB_EXT:8c40 SRGB_ALPHA_EXT:8c42 SRGB8_ALPHA8_EXT:8c43 FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING_EXT:8210',
  EXT_texture_compression_bptc: `COMPRESSED_RGBA_BPTC_UNORM_EXT:8e8c COMPRESSED_SRGB_ALPHA_BPTC_UNORM_EXT:8e8d COMPRESSED_RGB_BPTC_SIGNED_FLOAT_EXT:8e8e
    COMPRESSED_RGB_BPTC_UNSIGNED_FLOAT_EXT:8e8f`,
  EXT_texture_compression_rgtc: `COMPRESSED_RED_RGTC1_EXT:8dbb COMPRESSED_SIGNED_RED_RGTC1_EXT:8dbc COMPRESSED_RED_GREEN_RGTC2_EXT:8dbd
    COMPRESSED_SIGNED_RED_GREEN_RGTC2_EXT:8dbe`,
  EXT_texture_filter_anisotropic: 'TEXTURE_MAX_ANISOTROPY_EXT:84fe MAX_TEXTURE_MAX_ANISOTROPY_EXT:84ff',
  EXT_texture_mirror_clamp_to_edge: 'MIRROR_CLAMP_TO_EDGE_EXT:8743',
  EXT_texture_norm16: `R16_EXT:822a RG16_EXT:822c RGB16_EXT:8054 RGBA16_EXT:805b R16_SNORM_EXT:8f98 RG16_SNORM_EXT:8f99 RGB16_SNORM_EXT:8f9a RGBA16_SNORM_EXT:8f9b`,
  KHR_parallel_shader_compile: 'COMPLETION_STATUS_KHR:91b1',
  OES_shader_multisample_interpolation: 'MIN_FRAGMENT_INTERPOLATION_OFFSET_OES:8e5b MAX_FRAGMENT_INTERPOLATION_OFFSET_OES:8e5c FRAGMENT_INTERPOLATION_OFFSET_BITS_OES:8e5d',
  OES_standard_derivatives: 'FRAGMENT_SHADER_DERIVATIVE_HINT_OES:8b8b',
  OES_texture_half_float: 'HALF_FLOAT_OES:8d61',
  OES_vertex_array_object: 'VERTEX_ARRAY_BINDING_OES:85b5',
  OVR_multiview2: `FRAMEBUFFER_ATTACHMENT_TEXTURE_NUM_VIEWS_OVR:9630 FRAMEBUFFER_ATTACHMENT_TEXTURE_BASE_VIEW_INDEX_OVR:9632 MAX_VIEWS_OVR:9631
    FRAMEBUFFER_INCOMPLETE_VIEW_TARGETS_OVR:9633`,
  WEBGL_blend_func_extended: `SRC1_COLOR_WEBGL:88f9 SRC1_ALPHA_WEBGL:8589 ONE_MINUS_SRC1_COLOR_WEBGL:88fa ONE_MINUS_SRC1_ALPHA_WEBGL:88fb
    MAX_DUAL_SOURCE_DRAW_BUFFERS_WEBGL:88fc`,
  WEBGL_clip_cull_distance: `MAX_CLIP_DISTANCES_WEBGL:d32 MAX_CULL_DISTANCES_WEBGL:82f9 MAX_COMBINED_CLIP_AND_CULL_DISTANCES_WEBGL:82fa CLIP_DISTANCE0_WEBGL:3000
    CLIP_DISTANCE1_WEBGL:3001 CLIP_DISTANCE2_WEBGL:3002 CLIP_DISTANCE3_WEBGL:3003 CLIP_DISTANCE4_WEBGL:3004 CLIP_DISTANCE5_WEBGL:3005
    CLIP_DISTANCE6_WEBGL:3006 CLIP_DISTANCE7_WEBGL:3007`,
  WEBGL_color_buffer_float: 'RGBA32F_EXT:8814 FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE_EXT:8211 UNSIGNED_NORMALIZED_EXT:8c17',
  WEBGL_compressed_texture_s3tc: `COMPRESSED_RGB_S3TC_DXT1_EXT:83f0 COMPRESSED_RGBA_S3TC_DXT1_EXT:83f1 COMPRESSED_RGBA_S3TC_DXT3_EXT:83f2 COMPRESSED_RGBA_S3TC_DXT5_EXT:83f3`,
  WEBGL_compressed_texture_s3tc_srgb: `COMPRESSED_SRGB_S3TC_DXT1_EXT:8c4c COMPRESSED_SRGB_ALPHA_S3TC_DXT1_EXT:8c4d COMPRESSED_SRGB_ALPHA_S3TC_DXT3_EXT:8c4e
    COMPRESSED_SRGB_ALPHA_S3TC_DXT5_EXT:8c4f`,
  WEBGL_debug_renderer_info: 'UNMASKED_VENDOR_WEBGL:9245 UNMASKED_RENDERER_WEBGL:9246',
  WEBGL_depth_texture: 'UNSIGNED_INT_24_8_WEBGL:84fa',
  WEBGL_draw_buffers: `COLOR_ATTACHMENT0_WEBGL:8ce0 COLOR_ATTACHMENT1_WEBGL:8ce1 COLOR_ATTACHMENT2_WEBGL:8ce2 COLOR_ATTACHMENT3_WEBGL:8ce3
    COLOR_ATTACHMENT4_WEBGL:8ce4 COLOR_ATTACHMENT5_WEBGL:8ce5 COLOR_ATTACHMENT6_WEBGL:8ce6 COLOR_ATTACHMENT7_WEBGL:8ce7
    COLOR_ATTACHMENT8_WEBGL:8ce8 COLOR_ATTACHMENT9_WEBGL:8ce9 COLOR_ATTACHMENT10_WEBGL:8cea COLOR_ATTACHMENT11_WEBGL:8ceb
    COLOR_ATTACHMENT12_WEBGL:8cec COLOR_ATTACHMENT13_WEBGL:8ced COLOR_ATTACHMENT14_WEBGL:8cee COLOR_ATTACHMENT15_WEBGL:8cef
    DRAW_BUFFER0_WEBGL:8825 DRAW_BUFFER1_WEBGL:8826 DRAW_BUFFER2_WEBGL:8827 DRAW_BUFFER3_WEBGL:8828 DRAW_BUFFER4_WEBGL:8829
    DRAW_BUFFER5_WEBGL:882a DRAW_BUFFER6_WEBGL:882b DRAW_BUFFER7_WEBGL:882c DRAW_BUFFER8_WEBGL:882d DRAW_BUFFER9_WEBGL:882e
    DRAW_BUFFER10_WEBGL:882f DRAW_BUFFER11_WEBGL:8830 DRAW_BUFFER12_WEBGL:8831 DRAW_BUFFER13_WEBGL:8832 DRAW_BUFFER14_WEBGL:8833
    DRAW_BUFFER15_WEBGL:8834 MAX_COLOR_ATTACHMENTS_WEBGL:8cdf MAX_DRAW_BUFFERS_WEBGL:8824`,
  WEBGL_polygon_mode: 'POLYGON_MODE_WEBGL:b40 POLYGON_OFFSET_LINE_WEBGL:2a02 LINE_WEBGL:1b01 FILL_WEBGL:1b02',
  WEBGL_provoking_vertex: 'FIRST_VERTEX_CONVENTION_WEBGL:8e4d LAST_VERTEX_CONVENTION_WEBGL:8e4e PROVOKING_VERTEX_WEBGL:8e4f',
  WEBGL_stencil_texturing: 'DEPTH_STENCIL_TEXTURE_MODE_WEBGL:90ea STENCIL_INDEX_WEBGL:1901',
};
/** Methods of the engine that only extensions of WebGL 2 have. */
const ONLY_EXTENSIONS = ['drawArraysInstancedBaseInstance', 'drawElementsInstancedBaseVertexBaseInstance', 'multiDrawArrays', 'multiDrawElements', 'multiDrawArraysInstanced',
  'multiDrawElementsInstanced', 'multiDrawArraysInstancedBaseInstance', 'multiDrawElementsInstancedBaseVertexBaseInstance', 'getTranslatedShaderSource', 'queryCounter', 'enablei', 'disablei',
  'blendEquationi', 'blendEquationSeparatei', 'blendFunci', 'blendFuncSeparatei', 'colorMaski', 'clipControl', 'polygonMode', 'polygonOffsetClamp', 'framebufferTextureMultiviewOVR'];

/** The parts that have fields: what the driver tells about something. */
const facts = new WeakMap();
const fact = (cls, l) => { const o = new cls(SECRET); facts.set(o, l); return o; };
class WebGLObject { constructor(key = 0) { secret(key); } }
class WebGLBuffer extends WebGLObject {}
class WebGLFramebuffer extends WebGLObject {}
class WebGLProgram extends WebGLObject {}
class WebGLQuery extends WebGLObject {}
class WebGLRenderbuffer extends WebGLObject {}
class WebGLSampler extends WebGLObject {}
class WebGLShader extends WebGLObject {}
class WebGLSync extends WebGLObject {}
class WebGLTexture extends WebGLObject {}
class WebGLTransformFeedback extends WebGLObject {}
class WebGLVertexArrayObject extends WebGLObject {}
class WebGLUniformLocation { constructor(key = 0) { secret(key); } }
class WebGLActiveInfo {
  constructor(key = 0) { secret(key); }
  get size() { return facts.get(this)[1]; } get type() { return facts.get(this)[2]; } get name() { return facts.get(this)[0]; }
}
class WebGLShaderPrecisionFormat {
  constructor(key = 0) { secret(key); }
  get rangeMin() { return facts.get(this)[0]; } get rangeMax() { return facts.get(this)[1]; } get precision() { return facts.get(this)[2]; }
}
class WebGLContextEvent extends Event {
  #m;
  constructor(type, init = undefined) { need(arguments, 1, 'constructor', 'WebGLContextEvent'); super(type, init); this.#m = `${dictionary(init, 'WebGLContextEventInit').statusMessage ?? ''}`; }
  get statusMessage() { return this.#m; }
}
class WebGLRenderingContext { constructor(key = 0) { secret(key); } }
class WebGL2RenderingContext { constructor(key = 0) { secret(key); } }
const all = { WebGLObject, WebGLBuffer, WebGLFramebuffer, WebGLProgram, WebGLQuery, WebGLRenderbuffer, WebGLSampler, WebGLShader, WebGLSync, WebGLTexture,
  WebGLTransformFeedback, WebGLVertexArrayObject, WebGLUniformLocation, WebGLActiveInfo, WebGLShaderPrecisionFormat, WebGLContextEvent, WebGLRenderingContext, WebGL2RenderingContext };
for (const n in all) expose(n, all[n]);
// In the order of the kinds that the engine has.
N.glProtos([WebGLBuffer, WebGLFramebuffer, WebGLProgram, WebGLQuery, WebGLRenderbuffer, WebGLSampler, WebGLShader, WebGLSync, WebGLTexture, WebGLTransformFeedback,
  WebGLVertexArrayObject, WebGLUniformLocation].map((c) => c.prototype));

// Methods that only extensions show are kept here.
const raw = {};
N.glMethods(raw, false, true);

// ---- pictures ------------------------------------------------------------

/** Hands over something that a page can draw. */
function picture(gl, where, sub, deep, place, format, type, source, method) {
  let how = 2, w, h;
  if (source instanceof ImageData) [source, w, h] = imageBytes(source), how = 3;
  else if (source instanceof OffscreenCanvas) source = offscreen(source);
  else if (source instanceof ImageBitmap) how = 4;
  else if (T.frames.is?.(source)) { if (T.frames.closed(source)) return N.glFail(gl, 0x502); source = T.frames.bitmap(source); how = 4; }
  else if (source === null || typeof source !== 'object') throw new TypeError(`Failed to execute '${method}' on '${gl[Symbol.toStringTag]}': Overload resolution failed.`);
  N.glTex(gl, sub, deep, ...where, ...place, format, type, how, source, 0, w, h);
}
function pixels(gl, where, sub, deep, place, format, type, source, offset, method) {
  if (source === null || source === undefined) return N.glTex(gl, sub, deep, ...where, ...place, format, type, 0, null);
  if (isView(source)) return N.glTex(gl, sub, deep, ...where, ...place, format, type, 0, source, offset);
  const two = gl instanceof WebGL2RenderingContext;
  if (typeof source === 'object' && two) return picture(gl, where, sub, deep, place, format, type, source, method);
  if (!two) throw new TypeError(`Failed to execute '${method}' on 'WebGLRenderingContext': parameter 9 is not of type 'ArrayBufferView'.`);
  N.glTex(gl, sub, deep, ...where, ...place, format, type, 1, Number(source));
}
const arity = (gl, method, l, n) => { throw new TypeError(`Failed to execute '${method}' on '${gl[Symbol.toStringTag]}': Valid arities are: [${l}], but ${n} arguments provided.`); };
/** Borders have not been allowed for a long time. */
const bordered = (gl, border) => (border | 0) !== 0 && (N.glLost(gl) || N.glFail(gl, 0x501), true);
const infos = (name) => ({ [name](program, index) { const l = Reflect.apply(raw[name], this, arguments); return l && fact(WebGLActiveInfo, l); } })[name];

const enabled = new WeakMap(), given = new WeakMap(), names = new WeakMap();
const members = {
  get canvas() { return canvasOf.get(this) ?? null; },
  get drawingBufferWidth() { return N.glSize(this)[0]; },
  get drawingBufferHeight() { return N.glSize(this)[1]; },
  get drawingBufferColorSpace() { return given.get(this).space; },
  set drawingBufferColorSpace(v) { if (v === 'srgb' || v === 'display-p3') { given.get(this).space = `${v}`; N.glWide(this, true, v === 'display-p3'); } },
  get unpackColorSpace() { return given.get(this).unpack; },
  set unpackColorSpace(v) { if (v === 'srgb' || v === 'display-p3') { given.get(this).unpack = `${v}`; N.glWide(this, false, v === 'display-p3'); } },
  get drawingBufferFormat() { N.glSize(this); return given.get(this).options.alpha ? 0x8058 : 0x8051; },
  getContextAttributes() { return N.glLost(this) ? null : { ...given.get(this).options }; },
  getSupportedExtensions() { return N.glLost(this) ? null : N.glExtensions(this); },
  getExtension(name) {
    need(arguments, 1, 'getExtension', this[Symbol.toStringTag]);
    name = `${name}`.toLowerCase();
    return N.glLost(this) ? null : extension(this, names.get(this).get(name));
  },
  makeXRCompatible() { return T.Promise.resolve(); },
  getActiveAttrib: infos('getActiveAttrib'),
  getActiveUniform: infos('getActiveUniform'),
  getShaderPrecisionFormat(kind, precision) { const l = Reflect.apply(raw.getShaderPrecisionFormat, this, arguments); return l && fact(WebGLShaderPrecisionFormat, l); },
  texImage2D(target, level, inner, a, b, c, d, e, f, offset) {
    const n = arguments.length, where = [target, level, inner];
    if (n < 6) need(arguments, 6, 'texImage2D', this[Symbol.toStringTag]);
    if (n < 9) { if (n !== 6) arity(this, 'texImage2D', '6, 9', n); return picture(this, where, false, false, [0, 0, 0, -1, -1, 1], a, b, c, 'texImage2D'); }
    if (!bordered(this, c)) pixels(this, where, false, false, [0, 0, 0, a, b, 1], d, e, f, offset, 'texImage2D');
  },
  texSubImage2D(target, level, x, y, a, b, c, d, e, offset) {
    const n = arguments.length, where = [target, level, 0];
    if (n < 7) need(arguments, 7, 'texSubImage2D', this[Symbol.toStringTag]);
    if (n < 9) { if (n !== 7) arity(this, 'texSubImage2D', '7, 9', n); return picture(this, where, true, false, [x, y, 0, -1, -1, 1], a, b, c, 'texSubImage2D'); }
    pixels(this, where, true, false, [x, y, 0, a, b, 1], c, d, e, offset, 'texSubImage2D');
  },
  compressedTexImage2D(target, level, inner, w, h, border, data, start, length) {
    need(arguments, 7, 'compressedTexImage2D', this[Symbol.toStringTag]);
    N.glCompressed(this, false, false, target, level, inner, 0, 0, 0, w, h, 1, border, data, start, length);
  },
  compressedTexSubImage2D(target, level, x, y, w, h, format, data, start, length) {
    need(arguments, 8, 'compressedTexSubImage2D', this[Symbol.toStringTag]);
    N.glCompressed(this, true, false, target, level, format, x, y, 0, w, h, 1, 0, data, start, length);
  },
};
const more = {
  texImage3D(target, level, inner, w, h, d, border, format, type, source, offset) {
    need(arguments, 10, 'texImage3D', 'WebGL2RenderingContext');
    if (!bordered(this, border)) pixels(this, [target, level, inner], false, true, [0, 0, 0, w, h, d], format, type, source, offset, 'texImage3D');
  },
  texSubImage3D(target, level, x, y, z, w, h, d, format, type, source, offset) {
    need(arguments, 11, 'texSubImage3D', 'WebGL2RenderingContext');
    pixels(this, [target, level, 0], true, true, [x, y, z, w, h, d], format, type, source, offset, 'texSubImage3D');
  },
  compressedTexImage3D(target, level, inner, w, h, d, border, data, start, length) {
    need(arguments, 8, 'compressedTexImage3D', 'WebGL2RenderingContext');
    N.glCompressed(this, false, true, target, level, inner, 0, 0, 0, w, h, d, border, data, start, length);
  },
  compressedTexSubImage3D(target, level, x, y, z, w, h, d, format, data, start, length) {
    need(arguments, 10, 'compressedTexSubImage3D', 'WebGL2RenderingContext');
    N.glCompressed(this, true, true, target, level, format, x, y, z, w, h, d, 0, data, start, length);
  },
  getTransformFeedbackVarying: infos('getTransformFeedbackVarying'),
};
for (const [cls, two] of [[WebGLRenderingContext, false], [WebGL2RenderingContext, true]]) {
  const p = cls.prototype;
  N.glMethods(p, two, false);
  for (const k of ONLY_EXTENSIONS) delete p[k];
  extend(p, members);
  if (two) extend(p, more);
  N.constants(cls, ONE);
  if (two) N.constants(cls, `${TWO} TIMEOUT_IGNORED:-1`);
}

// ---- extensions ----------------------------------------------------------

/** What methods of extensions are called, and what they do. */
const METHODS = {
  ANGLE_instanced_arrays: { drawArraysInstancedANGLE: 'drawArraysInstanced', drawElementsInstancedANGLE: 'drawElementsInstanced', vertexAttribDivisorANGLE: 'vertexAttribDivisor' },
  EXT_clip_control: { clipControlEXT: 'clipControl' },
  EXT_disjoint_timer_query: { createQueryEXT: 'createQuery', deleteQueryEXT: 'deleteQuery', isQueryEXT: 'isQuery', beginQueryEXT: 'beginQuery', endQueryEXT: 'endQuery',
    queryCounterEXT: 'queryCounter', getQueryEXT: 'getQuery', getQueryObjectEXT: 'getQueryParameter' },
  EXT_disjoint_timer_query_webgl2: { queryCounterEXT: 'queryCounter' },
  EXT_polygon_offset_clamp: { polygonOffsetClampEXT: 'polygonOffsetClamp' },
  OES_draw_buffers_indexed: { enableiOES: 'enablei', disableiOES: 'disablei', blendEquationiOES: 'blendEquationi', blendEquationSeparateiOES: 'blendEquationSeparatei',
    blendFunciOES: 'blendFunci', blendFuncSeparateiOES: 'blendFuncSeparatei', colorMaskiOES: 'colorMaski' },
  OES_vertex_array_object: { createVertexArrayOES: 'createVertexArray', deleteVertexArrayOES: 'deleteVertexArray', isVertexArrayOES: 'isVertexArray', bindVertexArrayOES: 'bindVertexArray' },
  OVR_multiview2: { framebufferTextureMultiviewOVR: 'framebufferTextureMultiviewOVR' },
  WEBGL_debug_shaders: { getTranslatedShaderSource: 'getTranslatedShaderSource' },
  WEBGL_draw_buffers: { drawBuffersWEBGL: 'drawBuffers' },
  WEBGL_draw_instanced_base_vertex_base_instance: { drawArraysInstancedBaseInstanceWEBGL: 'drawArraysInstancedBaseInstance',
    drawElementsInstancedBaseVertexBaseInstanceWEBGL: 'drawElementsInstancedBaseVertexBaseInstance' },
  WEBGL_multi_draw: { multiDrawArraysWEBGL: 'multiDrawArrays', multiDrawElementsWEBGL: 'multiDrawElements', multiDrawArraysInstancedWEBGL: 'multiDrawArraysInstanced',
    multiDrawElementsInstancedWEBGL: 'multiDrawElementsInstanced' },
  WEBGL_multi_draw_instanced_base_vertex_base_instance: { multiDrawArraysInstancedBaseInstanceWEBGL: 'multiDrawArraysInstancedBaseInstance',
    multiDrawElementsInstancedBaseVertexBaseInstanceWEBGL: 'multiDrawElementsInstancedBaseVertexBaseInstance' },
  WEBGL_polygon_mode: { polygonModeWEBGL: 'polygonMode' },
  WEBGL_provoking_vertex: { provokingVertexWEBGL: 'provokingVertex' },
};
/** Extensions that come along with others. */
const ALONG = { OES_texture_float: ['WEBGL_color_buffer_float', 'EXT_float_blend'], WEBGL_color_buffer_float: ['EXT_float_blend'], EXT_color_buffer_float: ['EXT_float_blend'],
  OES_texture_half_float: ['EXT_color_buffer_half_float'], OES_draw_buffers_indexed: [], WEBGL_multi_draw_instanced_base_vertex_base_instance: ['WEBGL_multi_draw'] };
const kinds = new Map(), owner = new WeakMap();
function kind(name) {
  let p = kinds.get(name);
  if (p) return p;
  p = Object.create(Object.prototype, { [Symbol.toStringTag]: { value: name, configurable: true } });
  if (CONSTANTS[name]) N.constants(p, CONSTANTS[name]);
  const o = {};
  for (const [k, to] of Object.entries(METHODS[name] ?? {})) {
    const f = raw[to];
    o[k] = { [k](...a) {
      const gl = owner.get(this);
      if (!gl) throw new TypeError('Illegal invocation');
      return Reflect.apply(f, gl, a);
    } }[k];
    Object.defineProperty(o[k], 'length', { value: f.length, configurable: true });
  }
  if (name === 'WEBGL_lose_context') {
    o.loseContext = { loseContext() { lose(owner.get(this)); } }.loseContext;
    o.restoreContext = { restoreContext() { bring(owner.get(this)); } }.restoreContext;
  }
  extend(p, o);
  kinds.set(name, p);
  return p;
}
function extension(gl, name) {
  if (!name) return null;
  const l = enabled.get(gl);
  let e = l.get(name);
  if (!e) {
    e = Object.create(kind(name));
    owner.set(e, gl); l.set(name, e);
    N.glEnable(gl, name);
    for (const other of ALONG[name] ?? []) if (names.get(gl).has(other.toLowerCase())) extension(gl, other);
  }
  return e;
}

// ---- losing the context --------------------------------------------------

const tell = (gl, type, init) => { const e = new WebGLContextEvent(type, init); canvasOf.get(gl)?.dispatchEvent(e); return e; };
function lose(gl) {
  const s = given.get(gl);
  if (N.glLost(gl)) return N.glFail(gl, 0x502);
  N.glLost(gl, true);
  s.again = false;
  setTimeout(() => { s.again = tell(gl, 'webglcontextlost', { cancelable: true }).defaultPrevented; });
}
function bring(gl) {
  const s = given.get(gl);
  if (!N.glLost(gl) || !s.again) return N.glFail(gl, 0x502);
  setTimeout(() => {
    if (!N.glLost(gl)) return;
    N.glLost(gl, false);
    const old = enabled.get(gl).get('WEBGL_lose_context');
    enabled.set(gl, new Map());
    if (old) { enabled.get(gl).set('WEBGL_lose_context', old); N.glEnable(gl, 'WEBGL_lose_context'); }
    tell(gl, 'webglcontextrestored', {});
  });
}

/** Makes a context for a canvas; `element` is null for one off the screen. */
return (canvas, two, options, element, stop) => {
  const o = dictionary(options, 'WebGLContextAttributes');
  const flag = (k, d) => { const v = o[k]; return v === undefined ? d : !!v; };
  const power = (v) => v === undefined ? 'default' : `${v}`;
  const a = { alpha: flag('alpha', true), antialias: flag('antialias', true), depth: flag('depth', true), desynchronized: flag('desynchronized', false),
    failIfMajorPerformanceCaveat: flag('failIfMajorPerformanceCaveat', false), powerPreference: power(o.powerPreference),
    premultipliedAlpha: flag('premultipliedAlpha', true), preserveDrawingBuffer: flag('preserveDrawingBuffer', false), stencil: flag('stencil', false), xrCompatible: flag('xrCompatible', false) };
  if (!['default', 'low-power', 'high-performance'].includes(a.powerPreference))
    throw new TypeError(`Failed to execute 'getContext' on 'HTMLCanvasElement': Failed to read the 'powerPreference' property from 'WebGLContextAttributes': The provided value '${a.powerPreference}' is not a valid enum value of type CanvasPowerPreference.`);
  // Reading them may have run a script that did something to the canvas.
  if (stop()) return null;
  const flags = a.alpha | a.depth << 1 | a.stencil << 2 | a.antialias << 3 | a.premultipliedAlpha << 4 | a.preserveDrawingBuffer << 5;
  const cls = two ? WebGL2RenderingContext : WebGLRenderingContext;
  const made = N.glContext(cls.prototype, two, element, flags, canvas.width, canvas.height);
  if (!made) {
    canvas.dispatchEvent(new WebGLContextEvent('webglcontextcreationerror', { cancelable: true, statusMessage: 'Could not create a WebGL context.' }));
    return null;
  }
  const [gl, surface] = made;
  given.set(gl, { options: a, space: 'srgb', unpack: 'srgb', again: false });
  enabled.set(gl, new Map());
  names.set(gl, new Map(N.glExtensions(gl).map((n) => [n.toLowerCase(), n])));
  canvasOf.set(gl, canvas);
  return [gl, surface, !a.alpha];
};
})
