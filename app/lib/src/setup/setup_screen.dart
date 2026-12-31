import 'package:material_ui/material_ui.dart';

import '../../l10n/generated/texts.dart';
import '../device/device.dart';
import '../server/server.dart';
import 'setup.dart';

/// Address, username, password: asked once, and again if the server no longer
/// accepts the login.
class SetupScreen extends StatefulWidget {
  const SetupScreen({
    super.key,
    required this.serverAt,
    required this.onDone,
    this.before,
  });

  final LiedServer Function(Uri) serverAt;
  final Future<void> Function(Login) onDone;

  /// The login that is no longer accepted, if there was one.
  final Login? before;

  @override
  State<SetupScreen> createState() => _SetupScreenState();
}

class _SetupScreenState extends State<SetupScreen> {
  late final _address = TextEditingController(
    text: widget.before?.server.toString(),
  );
  late final _username = TextEditingController(text: widget.before?.username);
  final _password = TextEditingController();
  bool _working = false;
  String? _problem;

  @override
  void dispose() {
    _address.dispose();
    _username.dispose();
    _password.dispose();
    super.dispose();
  }

  Future<void> _connect() async {
    if (_working) return;
    final texts = Texts.of(context);
    if ([_address, _username, _password].any((c) => c.text.trim().isEmpty)) {
      setState(() => _problem = texts.setupFillIn);
      return;
    }
    setState(() {
      _working = true;
      _problem = null;
    });
    String? problem;
    try {
      final server = await findServer(_address.text, widget.serverAt);
      if (!mounted) return;
      if (server.encrypted || await _acceptUnencrypted(server.address.host)) {
        await widget.onDone(
          await logIn(
            server,
            username: _username.text,
            password: _password.text,
          ),
        );
      }
    } on ServerProblem catch (e) {
      problem = switch (e) {
        Unreachable() => texts.setupUnreachable,
        NotLied() => texts.setupNotLied,
        ServerTooOld() => texts.setupTooOld,
        LoginRefused() => texts.setupRefused,
        ServerBusy() => texts.setupBusy,
        UnexpectedAnswer() => texts.setupFailed,
      };
    } on Exception {
      // The key store, for example.
      problem = texts.setupFailed;
    }
    if (mounted) {
      setState(() {
        _working = false;
        _problem = problem;
      });
    }
  }

  Future<bool> _acceptUnencrypted(String host) async {
    final texts = Texts.of(context);
    return await showDialog<bool>(
          context: context,
          builder: (context) => AlertDialog(
            title: Text(texts.unencryptedTitle),
            content: Text(texts.unencryptedText(host)),
            actions: [
              TextButton(
                onPressed: () => Navigator.pop(context, false),
                child: Text(texts.cancel),
              ),
              TextButton(
                onPressed: () => Navigator.pop(context, true),
                child: Text(texts.continueAnyway),
              ),
            ],
          ),
        ) ??
        false;
  }

  @override
  Widget build(BuildContext context) {
    final texts = Texts.of(context);
    final theme = Theme.of(context);
    final problem = _problem;
    return Scaffold(
      body: SafeArea(
        child: Center(
          child: SingleChildScrollView(
            padding: const EdgeInsets.all(24),
            child: ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 440),
              child: AutofillGroup(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  spacing: 16,
                  children: [
                    Text(
                      texts.setupTitle,
                      style: theme.textTheme.headlineSmall,
                    ),
                    TextField(
                      controller: _address,
                      enabled: !_working,
                      keyboardType: TextInputType.url,
                      autocorrect: false,
                      textInputAction: TextInputAction.next,
                      decoration: InputDecoration(
                        labelText: texts.setupAddress,
                      ),
                    ),
                    TextField(
                      controller: _username,
                      enabled: !_working,
                      autocorrect: false,
                      autofillHints: const [AutofillHints.username],
                      textInputAction: TextInputAction.next,
                      decoration: InputDecoration(
                        labelText: texts.setupUsername,
                      ),
                    ),
                    TextField(
                      controller: _password,
                      enabled: !_working,
                      obscureText: true,
                      autofillHints: const [AutofillHints.password],
                      onSubmitted: (_) => _connect(),
                      decoration: InputDecoration(
                        labelText: texts.setupPassword,
                        helperText: texts.setupPasswordHint,
                        helperMaxLines: 3,
                      ),
                    ),
                    if (problem != null)
                      Text(
                        problem,
                        style: TextStyle(color: theme.colorScheme.error),
                      ),
                    FilledButton(
                      onPressed: _working ? null : _connect,
                      child: _working
                          ? const SizedBox.square(
                              dimension: 20,
                              child: CircularProgressIndicator(strokeWidth: 2),
                            )
                          : Text(texts.setupConnect),
                    ),
                  ],
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}
