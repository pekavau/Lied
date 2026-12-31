import 'package:intl/intl.dart';
import 'package:material_ui/material_ui.dart';

import '../../l10n/generated/texts.dart';
import '../looks/looks_screen.dart';
import 'library_controller.dart';

/// One quiet line. Only a refused login asks for something, because only the
/// player can fix it, and a server that is too old asks to pass it on. Beside it the way to the colours, except over the music:
/// nobody needs them there.
class SyncStatus extends StatelessWidget {
  const SyncStatus({
    super.key,
    required this.controller,
    required this.onLogIn,
  });

  final LibraryController controller;
  final VoidCallback onLogIn;

  @override
  Widget build(BuildContext context) {
    final texts = Texts.of(context);
    final needsLogin = controller.loginRefused || controller.login == null;
    final syncedAt = controller.library.syncedAt?.toLocal();
    final language = Localizations.localeOf(context).toString();
    final line = needsLogin
        ? texts.loginRefused
        : controller.serverTooOld
        ? texts.serverTooOld
        : controller.syncing
        ? texts.syncing
        : syncedAt == null
        ? texts.neverSynced
        : texts.syncedAt(DateFormat.MMMEd(language).add_Hm().format(syncedAt));
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 8),
      child: Row(
        children: [
          Expanded(
            child: Text(line, style: Theme.of(context).textTheme.bodySmall),
          ),
          if (needsLogin)
            TextButton(onPressed: onLogIn, child: Text(texts.logInAgain)),
          // Not `canPop`: that changes while another screen is on top.
          if (ModalRoute.of(context)?.isFirst ?? false)
            IconButton(
              onPressed: () => Navigator.push(
                context,
                MaterialPageRoute<void>(
                  builder: (context) => LooksScreen(controller: controller),
                ),
              ),
              icon: const Icon(Icons.palette_outlined),
              tooltip: texts.looksTitle,
            ),
        ],
      ),
    );
  }
}
