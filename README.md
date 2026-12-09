# Yapfast · fork Its-Ora

Fork perso de [Yapfast](https://github.com/yapfast/yapfast), client Discord natif en Rust.
Ce README ne liste que ce qui change par rapport au client de base.

## Télécharger

Onglet **[Releases](https://github.com/Its-Ora/yapfast/releases/latest)** → `Yapfast-…-windows-x64.zip` : extrais-le et lance `yapfast.exe`.
Windows uniquement. Chaque push sur `main` publie une nouvelle release automatiquement.
N'utilise pas « Update » dans Paramètres → About : il installerait la version officielle à la place du fork.

## Changements

**Logger (tout est gardé)**
- Tout ce que Discord envoie est enregistré sur ton PC, même quand tu es AFK : messages, modifications, suppressions, pièces jointes, images/vidéos des liens, avatars, emojis, stickers, et qui était en voc quand.
- Un message supprimé reste affiché **en rouge** avec « Message supprimé » (avec ses images/vidéos). Un message modifié affiche ses anciennes versions (« Avant : … »).
- Paramètres → **Logger** : choix du dossier, taille max (30 Go par défaut). Au-delà, les plus vieux fichiers puis les plus vieux messages sont supprimés.
- Discord n'envoie les messages des gros serveurs qu'aux clients abonnés : le serveur `663099429959630868` reste abonné en permanence, les autres sont loggés quand Discord les envoie (MP, groupes, petits serveurs, serveurs ouverts).

**Liste des salons**
- Quelqu'un écrit dans un salon : sa photo de profil apparaît au bout du salon, même si tu n'y es pas.
- Sinon : dernière activité (« Pseudo · il y a 5 min »). Salon vocal vide : « Pseudo est parti il y a 2 h ».
- Salons non lus en blanc et en gras, avec la petite barre à gauche, quel que soit le thème.

**Pings**
- Un ping (@toi) est toujours **bleu** : pastilles des serveurs et des MP, pastilles des salons, et message surligné en bleu. Même dans les serveurs mutés.

**Amis**
- La liste Amis (En ligne / Tous) est triée : ceux en voc avec toi en ce moment d'abord, puis ceux avec qui tu as été en voc le plus longtemps sur les 7 derniers jours.

**Barre des serveurs**
- Plus de petite barre blanche à gauche des serveurs pour les messages non lus (seulement sur les icônes de serveurs).
- Cacher des serveurs ou des dossiers : clic droit → **Hide server** / **Hide folder**. Un bouton **Show All** (œil) en bas de la liste les réaffiche (estompés) ; re-clic pour les recacher. Clic droit → **Show server again** pour l'enlever des cachés.
- Pings : seuls les @ directs (`@toi`) comptent. Les @everyone, @here et @rôle ne font plus de pastille rouge.

**Notifications et sons**
- En ligne, seuls les MP et les @ directs font une notif et un son. Tout le reste est muet.

**MP**
- Groupes d'amis dans la liste des MP à gauche : clic droit sur un MP → **Move to group** → **New group** (tu tapes le nom direct dans le titre, Entrée pour valider). Clic sur le titre d'un groupe pour le replier ; clic droit pour le renommer, changer sa couleur ou le supprimer. Stockés sur le PC.
- La recherche « Find a DM » trouve aussi les serveurs.

**Salons**
- Bouton rond pour revenir tout en bas d'un salon d'un coup.
- Clic sur « Voice connected » : ouvre le salon vocal.

**Traducteur IA**
- Bouton de traduction dans l'en-tête d'un salon : 1er clic = tout en **français**, 2e = en **anglais**, 3e = off. Seuls les messages des autres sont traduits, par paquets de 20, et gardés en cache (un message n'est demandé qu'une fois).
- Les clés API se mettent dans Paramètres → **Translator** : Groq, Gemini, Mistral, OpenRouter, Cerebras, GitHub Models, Cohere, NVIDIA, Hugging Face, SambaNova. **Add a key** pour en mettre plusieurs par service. Le modèle de chaque service est modifiable.
- Les services sont essayés dans cet ordre : une clé rate limitée, refusée ou en panne se met en pause et la suivante prend le relais. Les clés restent sur ton PC (`translate.json`), jamais dans les logs.

**Emojis**
- Tous les emojis custom sont utilisables sans Nitro dans les messages. Ceux que tu n'as pas le droit d'utiliser partent en lien d'image, comme FakeNitro de BetterDiscord. (Pas en réaction : Discord les refuse.)

**Spotify**
- Mini-lecteur Spotify en bas à gauche, au-dessus de l'appel : pochette, titre, temps, précédent / pause-lecture / suivant (contrôle = Spotify Premium). L'activité « Écoute Spotify » elle-même est maintenant dans la version officielle.

**Jeux**
- Les jeux protégés par un anti-cheat (VALORANT avec Vanguard…) sont détectés tout seuls avec leur vraie fiche Discord (nom + image), plus besoin de les ajouter à la main.

**Paramètres**
- Paramètres → Discord : la liste des comptes bloqués est repliée derrière un bouton **See blocked accounts** et les comptes ignorés derrière **See ignored accounts**.

## Licence

GPL-3.0-or-later, comme l'original : voir [LICENSE](LICENSE).
