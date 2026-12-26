// ADR-005 hard boundary: the design gallery (`tool/gallery/`) compiles for
// Flutter web, where dart:ffi and BLE-peripheral plugins do not exist. This
// test walks the full transitive web import graph starting from `tool/gallery/`
// (honouring `if (dart.library.ffi)` / `if (dart.library.io)` conditional
// imports) so neither a direct import nor an accidental transitive dependency
// through `lib/ui/` -> `lib/app/` can break web builds. It needs no device and
// no Rust library.
import 'dart:collection';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';

const String _packagePrefix = 'package:open_ledger_app/';

/// Direct tokens forbidden inside `tool/gallery/**` source files themselves.
const List<String> _directGalleryForbidden = <String>[
  'infrastructure/ffi/',
  'infrastructure/ble/',
  'package:ffi/',
  'dart:ffi',
  // AppState wires real native bridges; the gallery assembles fake deps.
  'package:open_ledger_app/app/',
  '../../lib/app/',
  '../../lib/main.dart',
];

/// Tokens forbidden anywhere in the transitive web import graph reachable from
/// `tool/gallery/**` once conditional imports are resolved for Flutter web.
const List<String> _transitiveWebForbidden = <String>[
  'dart:ffi',
  'package:ffi/',
  'package:universal_ble/',
  'lib/infrastructure/ble/',
  'lib/main.dart',
];

void main() {
  test('gallery stays FFI/BLE-free across direct and transitive web imports',
      () {
    final galleryDir = Directory('tool/gallery');
    expect(
      galleryDir.existsSync(),
      isTrue,
      reason: 'tool/gallery directory missing',
    );

    final directViolations = <String>[];
    final seeds = <String>[];

    for (final entity in galleryDir.listSync(recursive: true)) {
      if (entity is! File || !entity.path.endsWith('.dart')) continue;
      final normalized = _normalizePath(entity.path);
      seeds.add(normalized);

      final lines = entity.readAsLinesSync();
      for (var i = 0; i < lines.length; i++) {
        final line = lines[i].trimLeft();
        if (!line.startsWith('import') && !line.startsWith('export')) {
          continue;
        }
        for (final token in _directGalleryForbidden) {
          if (line.contains(token)) {
            directViolations.add(
              '$normalized:${i + 1}: contains "$token"\n  ${lines[i].trim()}',
            );
          }
        }
      }
    }

    expect(
      directViolations,
      isEmpty,
      reason: 'Gallery files must not directly import FFI/BLE/app entry points:'
          '\n${directViolations.join('\n')}',
    );

    // Walk the transitive web dependency graph (BFS so each violation reports
    // the shortest concrete import chain from tool/gallery/).
    final queue = Queue<String>.from(seeds);
    final parent = <String, ({String from, String uri})?>{
      for (final s in seeds) s: null,
    };
    final transitiveViolations = <String>[];

    while (queue.isNotEmpty) {
      final current = queue.removeFirst();
      final file = File(current);
      if (!file.existsSync()) continue;

      final targets = _extractWebDirectiveUris(file.readAsStringSync());
      for (final uri in targets) {
        final resolved = _resolveUri(current, uri);

        for (final forbidden in _transitiveWebForbidden) {
          if (uri.contains(forbidden) || resolved.contains(forbidden)) {
            final chain = _formatChain(current, parent, uri);
            transitiveViolations.add(
              'Forbidden web dependency "$forbidden" reachable via:\n  $chain',
            );
          }
        }

        if (resolved.endsWith('.dart') &&
            File(resolved).existsSync() &&
            !parent.containsKey(resolved)) {
          parent[resolved] = (from: current, uri: uri);
          queue.add(resolved);
        }
      }
    }

    expect(
      transitiveViolations,
      isEmpty,
      reason: 'Gallery transitively reaches non-web (FFI/BLE) libraries:\n'
          '${transitiveViolations.join('\n\n')}',
    );
  });
}

/// Extracts URIs selected when compiling for Flutter web from all `import`,
/// `export`, and `part` directives in [source].
///
/// For conditional directives like:
///   `import 'foo_stub.dart' if (dart.library.ffi) 'foo_io.dart';`
/// web evaluates `dart.library.ffi` and `dart.library.io` as `false` and
/// `dart.library.js_interop` / `dart.library.html` / `dart.library.js` as
/// `true`, selecting the matching branch or falling back to the default URI.
List<String> _extractWebDirectiveUris(String source) {
  final stripped = _stripComments(source);
  final uris = <String>[];

  final importExportRe = RegExp(
    r'''(?:^|[\s;])(?:import|export)\s+(['"])([^'"]+)\1([^;]*);''',
    multiLine: true,
  );
  final condBranchRe = RegExp(
    r'''if\s*\(\s*([^)]+?)\s*\)\s*(['"])([^'"]+)\2''',
  );

  for (final match in importExportRe.allMatches(stripped)) {
    final defaultUri = match.group(2)!;
    final tail = match.group(3) ?? '';

    String selected = defaultUri;
    for (final branch in condBranchRe.allMatches(tail)) {
      final condition = branch.group(1)!.trim();
      final branchUri = branch.group(3)!;
      if (_isWebConditionTrue(condition)) {
        selected = branchUri;
        break;
      }
    }
    uris.add(selected);
  }

  final partRe = RegExp(
    r'''(?:^|[\s;])part\s+(['"])([^'"]+)\1\s*;''',
    multiLine: true,
  );
  for (final match in partRe.allMatches(stripped)) {
    uris.add(match.group(2)!);
  }

  return uris;
}

bool _isWebConditionTrue(String condition) {
  // Handle simple `dart.library.X` and `dart.library.X == 'true'` forms.
  final normalized = condition.replaceAll(RegExp(r'\s+'), '');
  const webTrueLibraries = <String>[
    'dart.library.js_interop',
    'dart.library.html',
    'dart.library.js',
    'dart.library.js_util',
  ];
  for (final lib in webTrueLibraries) {
    if (normalized == lib ||
        normalized == "$lib=='true'" ||
        normalized == '$lib=="true"') {
      return true;
    }
  }
  return false;
}

/// Removes `// ...` and `/* ... */` comments while preserving string literals.
String _stripComments(String source) {
  final out = StringBuffer();
  var i = 0;
  final n = source.length;

  while (i < n) {
    final c = source[i];
    final next = i + 1 < n ? source[i + 1] : '';

    // Single-line comment.
    if (c == '/' && next == '/') {
      i += 2;
      while (i < n && source[i] != '\n') {
        i++;
      }
      continue;
    }

    // Block comment.
    if (c == '/' && next == '*') {
      i += 2;
      while (i + 1 < n && !(source[i] == '*' && source[i + 1] == '/')) {
        i++;
      }
      i = i + 2 <= n ? i + 2 : n;
      continue;
    }

    // Quoted string literal (single or double quotes, including raw/triple).
    if (c == "'" || c == '"') {
      final quote = c;
      final isTriple =
          i + 2 < n && source[i + 1] == quote && source[i + 2] == quote;
      if (isTriple) {
        out.write(source.substring(i, i + 3));
        i += 3;
        while (i < n) {
          if (i + 2 < n &&
              source[i] == quote &&
              source[i + 1] == quote &&
              source[i + 2] == quote) {
            out.write(source.substring(i, i + 3));
            i += 3;
            break;
          }
          if (source[i] == r'\' && i + 1 < n) {
            out.write(source.substring(i, i + 2));
            i += 2;
          } else {
            out.write(source[i]);
            i++;
          }
        }
      } else {
        out.write(c);
        i++;
        while (i < n) {
          if (source[i] == r'\' && i + 1 < n) {
            out.write(source.substring(i, i + 2));
            i += 2;
          } else {
            out.write(source[i]);
            if (source[i] == quote) {
              i++;
              break;
            }
            i++;
          }
        }
      }
      continue;
    }

    out.write(c);
    i++;
  }

  return out.toString();
}

String _resolveUri(String fromFile, String uri) {
  if (uri.startsWith(_packagePrefix)) {
    return _normalizePath('lib/${uri.substring(_packagePrefix.length)}');
  }
  if (uri.startsWith('dart:') || uri.startsWith('package:')) {
    return uri;
  }
  final dir = File(fromFile).parent.path;
  return _normalizePath('$dir/$uri');
}

String _normalizePath(String raw) {
  final parts = raw.replaceAll('\\', '/').split('/');
  final stack = <String>[];
  for (final part in parts) {
    if (part.isEmpty || part == '.') continue;
    if (part == '..' && stack.isNotEmpty && stack.last != '..') {
      stack.removeLast();
    } else {
      stack.add(part);
    }
  }
  return stack.join('/');
}

String _formatChain(
  String leaf,
  Map<String, ({String from, String uri})?> parent,
  String forbiddenUri,
) {
  final steps = <String>['$leaf -> $forbiddenUri'];
  var cursor = leaf;
  while (parent[cursor] != null) {
    final edge = parent[cursor]!;
    steps.add('${edge.from} -> ${edge.uri}');
    cursor = edge.from;
  }
  return steps.reversed.join('\n  ');
}
