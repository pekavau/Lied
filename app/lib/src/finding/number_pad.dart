import 'package:material_ui/material_ui.dart';

import '../../l10n/generated/texts.dart';
import '../library/library.dart';
import 'search.dart';

/// Large keys for the number that is called out. The title appears while
/// typing, and only "Open" opens: `4` may be the start of `41`.
class NumberPad extends StatefulWidget {
  const NumberPad({super.key, required this.pieces, required this.onOpen});

  final List<List<Part>> pieces;
  final ValueChanged<List<Part>> onOpen;

  @override
  State<NumberPad> createState() => _NumberPadState();
}

class _NumberPadState extends State<NumberPad> {
  /// No collection has longer numbers.
  static const _digits = 4;

  var _typed = '';

  void _type(int digit) {
    // No number starts with a zero.
    if (_typed.length == _digits || (_typed.isEmpty && digit == 0)) return;
    setState(() => _typed += '$digit');
  }

  @override
  Widget build(BuildContext context) => LayoutBuilder(
    builder: (context, constraints) {
      final portrait = constraints.maxHeight > constraints.maxWidth;
      return Flex(
        direction: portrait ? Axis.vertical : Axis.horizontal,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Expanded(flex: 2, child: _found(context)),
          Expanded(flex: 3, child: _keys(context)),
        ],
      );
    },
  );

  Widget _found(BuildContext context) {
    final texts = Texts.of(context);
    final style = Theme.of(context).textTheme;
    final found = withNumber(widget.pieces, _typed);
    return Center(
      child: SingleChildScrollView(
        padding: const EdgeInsets.all(12),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          spacing: 10,
          children: [
            Text(
              _typed.isEmpty ? texts.typeNumber : _typed,
              style: _typed.isEmpty ? style.titleLarge : style.displayMedium,
              textAlign: TextAlign.center,
            ),
            for (final piece in found)
              FilledButton(
                style: FilledButton.styleFrom(
                  minimumSize: const Size.fromHeight(64),
                ),
                onPressed: () => widget.onOpen(piece),
                child: Text(
                  texts.openPiece(piece.first.label, piece.first.title),
                  style: const TextStyle(fontSize: 20),
                  textAlign: TextAlign.center,
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                ),
              ),
            if (found.isEmpty && !mayContinue(widget.pieces, _typed))
              Text(
                texts.noSuchNumber,
                style: style.titleMedium,
                textAlign: TextAlign.center,
              ),
          ],
        ),
      ),
    );
  }

  Widget _keys(BuildContext context) {
    final texts = Texts.of(context);
    Widget digit(int n) => _Key(
      onPressed: () => _type(n),
      child: Text('$n', style: const TextStyle(fontSize: 34)),
    );
    return Padding(
      padding: const EdgeInsets.all(4),
      child: Column(
        children: [
          for (final first in [1, 4, 7])
            _row([for (var n = first; n < first + 3; n++) digit(n)]),
          _row([
            _Key(
              onPressed: () => setState(() => _typed = ''),
              child: Icon(Icons.clear, size: 30, semanticLabel: texts.clear),
            ),
            digit(0),
            _Key(
              onPressed: () => setState(
                () => _typed = _typed.isEmpty
                    ? ''
                    : _typed.substring(0, _typed.length - 1),
              ),
              child: Icon(
                Icons.backspace_outlined,
                size: 30,
                semanticLabel: texts.deleteDigit,
              ),
            ),
          ]),
        ],
      ),
    );
  }

  Widget _row(List<Widget> keys) => Expanded(
    child: Row(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [for (final key in keys) Expanded(child: key)],
    ),
  );
}

class _Key extends StatelessWidget {
  const _Key({required this.onPressed, required this.child});

  final VoidCallback onPressed;
  final Widget child;

  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.all(4),
    child: FilledButton.tonal(
      style: FilledButton.styleFrom(
        padding: EdgeInsets.zero,
        shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(14)),
      ),
      onPressed: onPressed,
      child: child,
    ),
  );
}
