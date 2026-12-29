import UIKit

/// The sky and the sea, at rest: what's there until the page is, and behind it. The colours are those of the page's app.css.
final class StartView: UIView {
    var again: (() -> Void)?

    private let sky = CAGradientLayer(), sea = CAGradientLayer()
    private let title = UILabel(), says = UILabel(), button = UIButton(type: .system), turning = UIActivityIndicatorView(style: .medium)
    /// Where the sea begins, below what the clock takes.
    private let level: CGFloat = 118

    override init(frame: CGRect) {
        super.init(frame: frame)
        layer.addSublayer(sky)
        layer.addSublayer(sea)
        sea.locations = [0, 0.5, 1]

        title.text = "godl"
        title.font = .systemFont(ofSize: 34, weight: .bold)
        title.textColor = .white
        says.font = .preferredFont(forTextStyle: .body)
        says.adjustsFontForContentSizeCategory = true
        says.textColor = .white
        says.numberOfLines = 0
        says.textAlignment = .center
        turning.color = .white
        var look = UIButton.Configuration.filled()
        look.title = "Try again"
        look.cornerStyle = .capsule
        look.baseBackgroundColor = .white
        look.baseForegroundColor = UIColor(rgb: 0x0b4fc4)
        look.contentInsets = NSDirectionalEdgeInsets(top: 13, leading: 26, bottom: 13, trailing: 26)
        button.configuration = look
        button.addTarget(self, action: #selector(tapped), for: .touchUpInside)

        let all = UIStackView(arrangedSubviews: [title, turning, says, button])
        all.axis = .vertical
        all.alignment = .center
        all.spacing = 18
        all.translatesAutoresizingMaskIntoConstraints = false
        addSubview(all)
        NSLayoutConstraint.activate([
            all.centerXAnchor.constraint(equalTo: centerXAnchor),
            all.centerYAnchor.constraint(equalTo: centerYAnchor),
            all.widthAnchor.constraint(lessThanOrEqualToConstant: 440),
            all.leadingAnchor.constraint(greaterThanOrEqualTo: safeAreaLayoutGuide.leadingAnchor, constant: 28),
        ])
        colour()
        waits()
    }

    required init?(coder: NSCoder) {
        fatalError("made in code only")
    }

    func waits() {
        turning.startAnimating()
        says.isHidden = true
        button.isHidden = true
    }

    func failed(_ why: String) {
        turning.stopAnimating()
        says.text = "godl couldn’t start.\n\(why)"
        says.isHidden = false
        button.isHidden = false
        UIAccessibility.post(notification: .screenChanged, argument: says)
    }

    @objc private func tapped() {
        again?()
    }

    private func colour() {
        let night = traitCollection.userInterfaceStyle == .dark
        backgroundColor = UIColor(rgb: night ? 0x0b2146 : 0xebf7ff)
        sky.colors = (night ? [0x0b2146, 0x0c2c5e] : [0xebf7ff, 0xb4e0ff]).map { UIColor(rgb: $0).cgColor }
        sea.colors = (night ? [0x1152be, 0x072b72, 0x051f56] : [0x37a6ff, 0x1266e3, 0x0b4cc8]).map { UIColor(rgb: $0).cgColor }
    }

    override func traitCollectionDidChange(_ before: UITraitCollection?) {
        super.traitCollectionDidChange(before)
        colour()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        let top = level + safeAreaInsets.top
        sky.frame = bounds
        sea.frame = CGRect(x: 0, y: top, width: bounds.width, height: max(0, bounds.height - top))
        CATransaction.commit()
    }
}

extension UIColor {
    convenience init(rgb: Int) {
        self.init(red: CGFloat(rgb >> 16 & 255) / 255, green: CGFloat(rgb >> 8 & 255) / 255, blue: CGFloat(rgb & 255) / 255, alpha: 1)
    }
}
