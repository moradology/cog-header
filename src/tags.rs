//! TIFF, GeoTIFF, and GDAL tag IDs and TIFF field type constants.
//!
//! Exposed publicly so downstream crates (such as GeoTIFF writers, inspectors, and embedders)
//! can reference standard tag and field-type IDs by name instead of magic numbers.

// ---------------------------------------------------------------------------
// Baseline & Extension TIFF Tag IDs
// ---------------------------------------------------------------------------

/// `NewSubfileType` (tag 254): bitmask identifying reduced-resolution overviews (bit 0),
/// multi-page images (bit 1), and transparency masks (bit 2).
pub const TAG_NEW_SUBFILE_TYPE: u16 = 254;
/// `ImageWidth` (tag 256): number of columns in the image.
pub const TAG_IMAGE_WIDTH: u16 = 256;
/// `ImageLength` (tag 257): number of rows in the image.
pub const TAG_IMAGE_LENGTH: u16 = 257;
/// `BitsPerSample` (tag 258): number of bits per component.
pub const TAG_BITS_PER_SAMPLE: u16 = 258;
/// `Compression` (tag 259): compression scheme used on the image data.
pub const TAG_COMPRESSION: u16 = 259;
/// `PhotometricInterpretation` (tag 262): color space of the image data.
pub const TAG_PHOTOMETRIC: u16 = 262;
/// `FillOrder` (tag 266): bit order within each byte.
pub const TAG_FILL_ORDER: u16 = 266;
/// `StripOffsets` (tag 273): byte offset of each strip.
pub const TAG_STRIP_OFFSETS: u16 = 273;
/// `SamplesPerPixel` (tag 277): number of components per pixel.
pub const TAG_SAMPLES_PER_PIXEL: u16 = 277;
/// `RowsPerStrip` (tag 278): number of rows per strip.
pub const TAG_ROWS_PER_STRIP: u16 = 278;
/// `StripByteCounts` (tag 279): compressed byte count of each strip.
pub const TAG_STRIP_BYTE_COUNTS: u16 = 279;
/// `PlanarConfiguration` (tag 284): chunky (1) vs planar (2) storage.
pub const TAG_PLANAR_CONFIG: u16 = 284;
/// `Predictor` (tag 317): mathematical operator applied before encoding.
pub const TAG_PREDICTOR: u16 = 317;
/// `ColorMap` (tag 320): RGB palette lookup table.
pub const TAG_COLOR_MAP: u16 = 320;
/// `TileWidth` (tag 322): tile width in pixels.
pub const TAG_TILE_WIDTH: u16 = 322;
/// `TileLength` (tag 323): tile height in pixels.
pub const TAG_TILE_LENGTH: u16 = 323;
/// `TileOffsets` (tag 324): byte offset of each tile.
pub const TAG_TILE_OFFSETS: u16 = 324;
/// `TileByteCounts` (tag 325): compressed byte count of each tile.
pub const TAG_TILE_BYTE_COUNTS: u16 = 325;
/// `SubIFDs` (tag 330): offsets of child IFDs (e.g. PROJ GTG subgrids).
pub const TAG_SUB_IFDS: u16 = 330;
/// `ExtraSamples` (tag 338): description of extra components (e.g., alpha).
pub const TAG_EXTRA_SAMPLES: u16 = 338;
/// `SampleFormat` (tag 339): how to interpret each data sample (uint, int, float, complex).
pub const TAG_SAMPLE_FORMAT: u16 = 339;
/// `JPEGTables` (tag 347): shared JPEG quantization/Huffman tables.
pub const TAG_JPEG_TABLES: u16 = 347;
/// `YCbCrCoefficients` (tag 529): `[LumaRed, LumaGreen, LumaBlue]` transformation coefficients.
pub const TAG_YCBCR_COEFFICIENTS: u16 = 529;
/// `YCbCrSubSampling` (tag 530): horizontal and vertical chroma subsampling factors `[horiz, vert]`.
pub const TAG_YCBCR_SUBSAMPLING: u16 = 530;
/// `ReferenceBlackWhite` (tag 532): 6 rationals `[refBlackY, refWhiteY, refBlackCb, refWhiteCb, refBlackCr, refWhiteCr]`.
pub const TAG_REFERENCE_BLACK_WHITE: u16 = 532;

// ---------------------------------------------------------------------------
// GeoTIFF, GDAL, LERC & RPC Tag IDs
// ---------------------------------------------------------------------------

/// `ModelPixelScaleTag` (tag 33550): `(ScaleX, ScaleY, ScaleZ)` pixel scale in model units.
pub const TAG_MODEL_PIXEL_SCALE: u16 = 33550;
/// `ModelTiepointTag` (tag 33922): `(I, J, K, X, Y, Z)` raster-to-model tiepoints / GCPs.
pub const TAG_MODEL_TIEPOINT: u16 = 33922;
/// `ModelTransformationTag` (tag 34264): 4x4 affine transformation matrix.
pub const TAG_MODEL_TRANSFORMATION: u16 = 34264;
/// `GeoKeyDirectoryTag` (tag 34735): GeoTIFF GeoKey directory entries.
pub const TAG_GEO_KEY_DIRECTORY: u16 = 34735;
/// `GeoDoubleParamsTag` (tag 34736): double-precision parameter values referenced by GeoKeys.
pub const TAG_GEO_DOUBLE_PARAMS: u16 = 34736;
/// `GeoAsciiParamsTag` (tag 34737): ASCII parameter values referenced by GeoKeys.
pub const TAG_GEO_ASCII_PARAMS: u16 = 34737;
/// `GDAL_METADATA` (tag 42112): XML metadata items (scale, offset, descriptions, RPC, etc.).
pub const TAG_GDAL_METADATA: u16 = 42112;
/// `GDAL_NODATA` (tag 42113): ASCII representation of the nodata value.
pub const TAG_GDAL_NODATA: u16 = 42113;
/// `LercParameters` (tag 50674): LERC version and additional compression code (Deflate/Zstd).
pub const TAG_LERC_PARAMETERS: u16 = 50674;
/// `RPCCoefficientTag` (tag 50844): 92 double-precision RPC00B sensor model coefficients.
pub const TAG_RPC_COEFFICIENT: u16 = 50844;

// ---------------------------------------------------------------------------
// TIFF & BigTIFF Field Types
// ---------------------------------------------------------------------------

/// 8-bit unsigned integer (`BYTE`, type 1).
pub const TYPE_BYTE: u16 = 1;
/// 8-bit byte containing a 7-bit ASCII code (`ASCII`, type 2).
pub const TYPE_ASCII: u16 = 2;
/// 16-bit unsigned integer (`SHORT`, type 3).
pub const TYPE_SHORT: u16 = 3;
/// 32-bit unsigned integer (`LONG`, type 4).
pub const TYPE_LONG: u16 = 4;
/// Two `LONG`s representing a fraction (`RATIONAL`, type 5).
pub const TYPE_RATIONAL: u16 = 5;
/// 8-bit signed integer (`SBYTE`, type 6).
pub const TYPE_SBYTE: u16 = 6;
/// 8-bit opaque byte (`UNDEFINED`, type 7).
pub const TYPE_UNDEFINED: u16 = 7;
/// 16-bit signed integer (`SSHORT`, type 8).
pub const TYPE_SSHORT: u16 = 8;
/// 32-bit signed integer (`SLONG`, type 9).
pub const TYPE_SLONG: u16 = 9;
/// Two `SLONG`s representing a signed fraction (`SRATIONAL`, type 10).
pub const TYPE_SRATIONAL: u16 = 10;
/// 32-bit IEEE floating point (`FLOAT`, type 11).
pub const TYPE_FLOAT: u16 = 11;
/// 64-bit IEEE floating point (`DOUBLE`, type 12).
pub const TYPE_DOUBLE: u16 = 12;
/// 32-bit unsigned IFD offset (`IFD`, type 13).
pub const TYPE_IFD: u16 = 13;
/// BigTIFF 64-bit unsigned integer (`LONG8`, type 16).
pub const TYPE_LONG8: u16 = 16;
/// BigTIFF 64-bit signed integer (`SLONG8`, type 17).
pub const TYPE_SLONG8: u16 = 17;
/// BigTIFF 64-bit unsigned IFD offset (`IFD8`, type 18).
pub const TYPE_IFD8: u16 = 18;

// ---------------------------------------------------------------------------
// GeoTIFF GeoKey IDs (GeoKeyDirectoryTag 34735)
// ---------------------------------------------------------------------------

/// `GTModelTypeGeoKey` (1024): 1 projected, 2 geographic, 3 geocentric.
pub const GEOKEY_GT_MODEL_TYPE: u16 = 1024;
/// `GTRasterTypeGeoKey` (1025): 1 PixelIsArea, 2 PixelIsPoint.
pub const GEOKEY_GT_RASTER_TYPE: u16 = 1025;
/// `GTCitationGeoKey` (1026): free-text GeoTIFF citation.
pub const GEOKEY_GT_CITATION: u16 = 1026;
/// `GeographicTypeGeoKey` (2048): geographic CRS EPSG code.
pub const GEOKEY_GEOGRAPHIC_TYPE: u16 = 2048;
/// `GeogGeodeticDatumGeoKey` (2050): geodetic datum EPSG code.
pub const GEOKEY_GEOG_GEODETIC_DATUM: u16 = 2050;
/// `GeogPrimeMeridianGeoKey` (2051): prime meridian EPSG code.
pub const GEOKEY_GEOG_PRIME_MERIDIAN: u16 = 2051;
/// `GeogAngularUnitsGeoKey` (2054): angular unit EPSG code (e.g. 9102 degrees).
pub const GEOKEY_GEOG_ANGULAR_UNITS: u16 = 2054;
/// `GeogEllipsoidGeoKey` (2056): ellipsoid EPSG code (e.g. 7030 WGS84).
pub const GEOKEY_GEOG_ELLIPSOID: u16 = 2056;
/// `GeogSemiMajorAxisGeoKey` (2057): ellipsoid semi-major axis.
pub const GEOKEY_GEOG_SEMI_MAJOR_AXIS: u16 = 2057;
/// `GeogSemiMinorAxisGeoKey` (2058): ellipsoid semi-minor axis.
pub const GEOKEY_GEOG_SEMI_MINOR_AXIS: u16 = 2058;
/// `GeogInvFlatteningGeoKey` (2059): ellipsoid inverse flattening.
pub const GEOKEY_GEOG_INV_FLATTENING: u16 = 2059;
/// `GeogPrimeMeridianLongGeoKey` (2061): prime meridian longitude.
pub const GEOKEY_GEOG_PRIME_MERIDIAN_LONG: u16 = 2061;
/// `ProjectedCSTypeGeoKey` (3072): projected CRS EPSG code (`32767` = user-defined).
pub const GEOKEY_PROJECTED_CS_TYPE: u16 = 3072;
/// `PCSCitationGeoKey` (3073): projected CRS citation (e.g. GDAL `ESRI PE String = ...`).
pub const GEOKEY_PCS_CITATION: u16 = 3073;
/// `ProjectionGeoKey` (3074): projection EPSG code (`32767` = user-defined).
pub const GEOKEY_PROJECTION: u16 = 3074;
/// `ProjCoordTransGeoKey` (3075): coordinate transformation method code.
pub const GEOKEY_PROJ_COORD_TRANS: u16 = 3075;
/// `ProjLinearUnitsGeoKey` (3076): linear unit code (e.g. 9001 metre).
pub const GEOKEY_PROJ_LINEAR_UNITS: u16 = 3076;
/// `ProjStdParallel1GeoKey` (3078): first standard parallel.
pub const GEOKEY_PROJ_STD_PARALLEL_1: u16 = 3078;
/// `ProjStdParallel2GeoKey` (3079): second standard parallel.
pub const GEOKEY_PROJ_STD_PARALLEL_2: u16 = 3079;
/// `ProjNatOriginLongGeoKey` (3080): longitude of natural origin.
pub const GEOKEY_PROJ_NAT_ORIGIN_LONG: u16 = 3080;
/// `ProjNatOriginLatGeoKey` (3081): latitude of natural origin.
pub const GEOKEY_PROJ_NAT_ORIGIN_LAT: u16 = 3081;
/// `ProjFalseEastingGeoKey` (3082): false easting.
pub const GEOKEY_PROJ_FALSE_EASTING: u16 = 3082;
/// `ProjFalseNorthingGeoKey` (3083): false northing.
pub const GEOKEY_PROJ_FALSE_NORTHING: u16 = 3083;
/// `ProjFalseOriginLongGeoKey` (3084): longitude of false origin.
pub const GEOKEY_PROJ_FALSE_ORIGIN_LONG: u16 = 3084;
/// `ProjFalseOriginLatGeoKey` (3085): latitude of false origin.
pub const GEOKEY_PROJ_FALSE_ORIGIN_LAT: u16 = 3085;
/// `ProjFalseOriginEastingGeoKey` (3086): easting at false origin.
pub const GEOKEY_PROJ_FALSE_ORIGIN_EASTING: u16 = 3086;
/// `ProjFalseOriginNorthingGeoKey` (3087): northing at false origin.
pub const GEOKEY_PROJ_FALSE_ORIGIN_NORTHING: u16 = 3087;
/// `ProjCenterLongGeoKey` (3088): longitude of projection center.
pub const GEOKEY_PROJ_CENTER_LONG: u16 = 3088;
/// `ProjCenterLatGeoKey` (3089): latitude of projection center.
pub const GEOKEY_PROJ_CENTER_LAT: u16 = 3089;
/// `ProjCenterEastingGeoKey` (3090): easting at projection center.
pub const GEOKEY_PROJ_CENTER_EASTING: u16 = 3090;
/// `ProjCenterNorthingGeoKey` (3091): northing at projection center.
pub const GEOKEY_PROJ_CENTER_NORTHING: u16 = 3091;
/// `ProjScaleAtNatOriginGeoKey` (3092): scale factor at natural origin.
pub const GEOKEY_PROJ_SCALE_AT_NAT_ORIGIN: u16 = 3092;
/// `ProjScaleAtCenterGeoKey` (3093): scale factor at projection center.
pub const GEOKEY_PROJ_SCALE_AT_CENTER: u16 = 3093;
/// `ProjAzimuthAngleGeoKey` (3094): azimuth angle of initial line.
pub const GEOKEY_PROJ_AZIMUTH_ANGLE: u16 = 3094;
/// `ProjStraightVertPoleLongGeoKey` (3095): central meridian of polar stereographic.
pub const GEOKEY_PROJ_STRAIGHT_VERT_POLE_LONG: u16 = 3095;
/// `ProjRectifiedGridAngleGeoKey` (3096): rectified grid angle.
pub const GEOKEY_PROJ_RECTIFIED_GRID_ANGLE: u16 = 3096;
/// `VerticalCSTypeGeoKey` (4096): vertical CRS EPSG code.
pub const GEOKEY_VERTICAL_CS_TYPE: u16 = 4096;
/// `VerticalUnitsGeoKey` (4099): vertical linear units EPSG code.
pub const GEOKEY_VERTICAL_UNITS: u16 = 4099;
