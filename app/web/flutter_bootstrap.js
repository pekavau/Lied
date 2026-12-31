{{flutter_js}}
{{flutter_build_config}}

// Load the engine and fallback fonts from this server, never from Google
// (see index.html).
_flutter.loader.load({
  config: {
    canvasKitBaseUrl: 'canvaskit/',
    fontFallbackBaseUrl: 'assets/fonts/fallback/',
  },
});
